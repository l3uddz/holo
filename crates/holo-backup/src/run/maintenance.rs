//! Post-backup remote sync (`restic copy`), two-phase unpublish-first expiry,
//! and write-ahead deferred `restic prune --max-unused 5%`.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context as _, Result};
use holo_config::{Config, Key};
use holo_log::{detail, done, note, step};
use tracing::warn;

use super::state;
use crate::manifest::{Kind, Manifest, Status};
use crate::notify::Summary;
use crate::repo::{self, AppSnapshot, GroupedRun, RepoTarget, UploadPlace};
use crate::restic::Restic;
use crate::retention::{self, RemotePolicy, RepoRun, RunHealth};
use crate::signals::Interrupt;

pub(crate) const DEFAULT_MAX_UNUSED: &str = "5%";

pub(super) struct MaintainParams<'a> {
    pub config: &'a Config,
    pub restic: &'a Restic,
    pub host: &'a str,
    pub target: &'a RepoTarget,
    pub was_pending: bool,
    pub had_failed_or_rewritten: bool,
    pub interrupt: &'a Interrupt,
}

/// Runs post-backup remote mirroring (when `backup_keep_local >= 1` and
/// `backup_remote` is set), two-phase unpublish-first expiry, and deferred
/// pruning. Never runs `prune` while interrupted (exit 130).
pub(super) fn maintain(
    params: &MaintainParams<'_>,
    mut summary: Option<&mut Summary>,
) -> Result<bool> {
    params.interrupt.check()?;
    if params.target.is_remote() {
        let failed = maintain_remote_only(params, summary.as_deref_mut())?;
        return Ok(failed);
    }
    let local_path = params.target.restic_arg();
    if params.config.get(Key::BackupRemote).is_some() {
        let failed = maintain_local_and_remote(params, &local_path, summary.as_deref_mut())?;
        return Ok(failed);
    }
    let failed = maintain_local_only(params, &local_path, summary)?;
    Ok(failed)
}

fn maintain_remote_only(
    params: &MaintainParams<'_>,
    summary: Option<&mut Summary>,
) -> Result<bool> {
    let policy = RemotePolicy::from_config(params.config)?;
    let tz = retention::load_timezone(params.config.get(Key::Timezone))?;
    let repo_arg = params.target.restic_arg();
    let snaps = params
        .restic
        .snapshots(params.config, &repo_arg, Some(params.interrupt), None)?
        .unwrap_or_default();
    let groups = repo::group_snapshots(snaps);
    let verified = verify_repo_runs(
        params.restic,
        params.config,
        &repo_arg,
        &groups,
        params.host,
        Some(params.interrupt),
    )?;
    if verified.had_verification_error {
        warn!("skipping remote expiry because one or more runs could not be verified");
        return Ok(true);
    }
    let expired = retention::plan_remote_expiry(&verified.runs, params.host, policy, &tz)?;
    let expired_set: BTreeSet<String> = expired.iter().cloned().collect();
    let needs_prune = params.was_pending || !expired.is_empty() || params.had_failed_or_rewritten;
    let failed = apply_expiry_and_prune(
        params.restic,
        params.config,
        &repo_arg,
        &groups,
        &expired_set,
        params.host,
        needs_prune,
        true,
        params.interrupt,
        summary,
    )?;
    if !failed {
        state::clear_prune_pending(params.config, true)?;
    }
    Ok(failed)
}

fn maintain_local_only(
    params: &MaintainParams<'_>,
    local_arg: &str,
    summary: Option<&mut Summary>,
) -> Result<bool> {
    let keep_local = repo::keep_local_count(params.config)?;
    let snaps = params
        .restic
        .snapshots(params.config, local_arg, Some(params.interrupt), None)?
        .unwrap_or_default();
    let groups = repo::group_snapshots(snaps);
    let verified = verify_repo_runs(
        params.restic,
        params.config,
        local_arg,
        &groups,
        params.host,
        Some(params.interrupt),
    )?;
    if verified.had_verification_error {
        warn!("skipping local expiry because one or more runs could not be verified");
        return Ok(true);
    }
    let plan = retention::plan_local(&verified.runs, params.host, keep_local, &BTreeSet::new());
    note_other_hosts(&plan.other_hosts);
    let expired_set: BTreeSet<String> = plan.expire.iter().cloned().collect();
    let needs_prune =
        params.was_pending || !plan.expire.is_empty() || params.had_failed_or_rewritten;
    let failed = apply_expiry_and_prune(
        params.restic,
        params.config,
        local_arg,
        &groups,
        &expired_set,
        params.host,
        needs_prune,
        false,
        params.interrupt,
        summary,
    )?;
    if !failed {
        state::clear_prune_pending(params.config, false)?;
    }
    Ok(failed)
}

fn maintain_local_and_remote(
    params: &MaintainParams<'_>,
    local_arg: &str,
    mut summary: Option<&mut Summary>,
) -> Result<bool> {
    let sync = sync_local_to_remote(
        params.restic,
        params.config,
        params.host,
        params.target,
        params.interrupt,
        summary.as_deref_mut(),
    )?;
    let mut failed = sync.failed;
    let Some(protected_local) = sync.protected_local else {
        // Remote listing failed: forget NO local runs.
        return Ok(true);
    };
    if sync.verified_local.had_verification_error || sync.remote_verification_error {
        warn!("skipping local expiry because one or more runs could not be verified");
        return Ok(true);
    }
    let keep_local = repo::keep_local_count(params.config)?;
    let plan = retention::plan_local(
        &sync.verified_local.runs,
        params.host,
        keep_local,
        &protected_local,
    );
    note_other_hosts(&plan.other_hosts);
    if plan.kept_not_uploaded > 0 {
        let noun = if plan.kept_not_uploaded == 1 {
            "run"
        } else {
            "runs"
        };
        warn!(
            "keeping {} finished local {noun} not yet on the remote; run `holo backup upload`",
            plan.kept_not_uploaded
        );
    }
    let expired_set: BTreeSet<String> = plan.expire.iter().cloned().collect();
    let needs_prune =
        params.was_pending || !plan.expire.is_empty() || params.had_failed_or_rewritten;
    let local_failed = apply_expiry_and_prune(
        params.restic,
        params.config,
        local_arg,
        &sync.local_groups,
        &expired_set,
        params.host,
        needs_prune,
        false,
        params.interrupt,
        summary,
    )?;
    if !local_failed {
        state::clear_prune_pending(params.config, false)?;
    }
    failed |= local_failed;
    Ok(failed)
}

pub(crate) struct SyncOutcome {
    pub failed: bool,
    pub uploaded_any: bool,
    /// `None` when the remote repository could not be listed (local retention
    /// must NOT delete anything in that case).
    pub protected_local: Option<BTreeSet<String>>,
    /// Non-expired remote runs of this host proven incomplete (missing
    /// manifest apps or promoted config).
    pub unconfirmed_remote: Vec<String>,
    /// Local runs with a promoted `kind:config` that failed manifest
    /// verification and have no confirmed remote copy.
    pub damaged_local: Vec<String>,
    /// True when any remote manifest verification failed during sync or expiry
    /// (suppresses destructive local expiry too so the last readable local copy
    /// is never deleted when its remote copy could not be verified).
    pub remote_verification_error: bool,
    /// Local snapshot groups and manifest verification reused for local expiry
    /// (avoiding a second dump pass or pass-to-pass health drift).
    pub local_groups: Vec<GroupedRun>,
    pub verified_local: VerifiedRuns,
}

impl SyncOutcome {
    fn remote_unavailable(local_groups: Vec<GroupedRun>) -> Self {
        Self {
            failed: true,
            uploaded_any: false,
            protected_local: None,
            unconfirmed_remote: Vec::new(),
            damaged_local: Vec::new(),
            remote_verification_error: false,
            local_groups,
            verified_local: VerifiedRuns::default(),
        }
    }
}

/// Copies missing finished local runs of `host` in the remote window oldest
/// first via `restic copy`, then applies remote retention and deferred prune.
pub(crate) fn sync_local_to_remote(
    restic: &Restic,
    config: &Config,
    host: &str,
    local_target: &RepoTarget,
    interrupt: &Interrupt,
    mut summary: Option<&mut Summary>,
) -> Result<SyncOutcome> {
    let policy = RemotePolicy::from_config(config)?;
    let tz = retention::load_timezone(config.get(Key::Timezone))?;
    let remote_target = repo::remote_repo(config, host)?;
    let remote_arg = remote_target.restic_arg();
    let local_arg = local_target.restic_arg();

    let local_groups = repo::group_snapshots(
        restic
            .snapshots(config, &local_arg, Some(interrupt), None)?
            .unwrap_or_default(),
    );
    let Some(mut remote_groups) =
        prepare_remote_groups(restic, config, &remote_target, local_target, interrupt)?
    else {
        return Ok(SyncOutcome::remote_unavailable(local_groups));
    };

    let verified_local = verify_repo_runs(
        restic,
        config,
        &local_arg,
        &local_groups,
        host,
        Some(interrupt),
    )?;
    let has_cross_repo_conflict =
        detect_cross_repo_config_conflicts(&local_groups, &remote_groups, host);
    let plan = plan_local_to_remote_sync(
        restic,
        config,
        &local_arg,
        &remote_arg,
        &local_groups,
        &remote_groups,
        &verified_local,
        host,
        policy,
        &tz,
        interrupt,
    )?;
    let was_remote_pending = if plan.sync_plan.uploads.is_empty() {
        state::is_prune_pending(config, true)
    } else {
        state::mark_prune_pending(config, true)?
    };

    let (remote_repair, initial_verify_error, remote_manifests) = resolve_remote_repair(
        restic,
        config,
        &remote_arg,
        &local_groups,
        &remote_groups,
        &plan,
        &verified_local,
        has_cross_repo_conflict,
        host,
        interrupt,
    )?;
    let copy_outcome = copy_pending_runs(
        restic,
        config,
        host,
        &local_arg,
        &remote_arg,
        &local_groups,
        &mut remote_groups,
        &verified_local.manifests,
        &plan.sync_plan,
        remote_repair,
        interrupt,
    )?;
    record_sync_summary(
        summary.as_deref_mut(),
        &plan.confirmed_remote.runs,
        &copy_outcome.uploaded_times,
        &plan.sync_plan.uploads,
    );
    let prior_verify_error = initial_verify_error || copy_outcome.manifest_error;
    let remote_expiry = finalize_remote_expiry(
        restic,
        config,
        host,
        &remote_arg,
        &remote_groups,
        &remote_manifests,
        policy,
        &tz,
        was_remote_pending,
        &copy_outcome,
        prior_verify_error,
        interrupt,
        summary,
    )?;
    Ok(SyncOutcome::completed(
        copy_outcome,
        remote_expiry,
        plan.damaged_local,
        local_groups,
        verified_local,
    ))
}

struct PlannedRemoteSync {
    confirmed_remote: ConfirmedRemote,
    damaged_local: Vec<String>,
    sync_plan: retention::RemoteSyncPlan,
}

#[allow(clippy::too_many_arguments)]
fn plan_local_to_remote_sync(
    restic: &Restic,
    config: &Config,
    local_arg: &str,
    remote_arg: &str,
    local_groups: &[GroupedRun],
    remote_groups: &[GroupedRun],
    verified_local: &VerifiedRuns,
    host: &str,
    policy: RemotePolicy,
    tz: &jiff::tz::TimeZone,
    interrupt: &Interrupt,
) -> Result<PlannedRemoteSync> {
    let confirmed_remote = confirmed_remote_runs(
        restic,
        config,
        local_arg,
        remote_arg,
        local_groups,
        remote_groups,
        &verified_local.manifests,
        host,
        Some(interrupt),
    )?;
    let confirmed_times: BTreeSet<&str> = confirmed_remote
        .runs
        .iter()
        .map(|r| r.time.as_str())
        .collect();
    let damaged_local = warn_damaged_unconfirmed_locals(
        restic,
        config,
        local_arg,
        local_groups,
        &verified_local.mismatches,
        &confirmed_times,
        host,
        interrupt,
    )?;
    let sync_plan = retention::plan_remote_uploads(
        &verified_local.runs,
        &confirmed_remote.runs,
        host,
        policy,
        tz,
    )?;
    Ok(PlannedRemoteSync {
        confirmed_remote,
        damaged_local,
        sync_plan,
    })
}

fn detect_cross_repo_config_conflicts(
    local_groups: &[GroupedRun],
    remote_groups: &[GroupedRun],
    host: &str,
) -> bool {
    let mut found = false;
    for local in local_groups.iter().filter(|g| g.host == host) {
        let Some(l_cfg) = local.config.as_ref() else {
            continue;
        };
        let Some(remote) = remote_groups
            .iter()
            .find(|r| r.host == host && r.time == local.time)
        else {
            continue;
        };
        if let Some(r_cfg) = remote.config.as_ref()
            && r_cfg.canonical_id() != l_cfg.canonical_id()
        {
            warn!(
                "run {} has conflicting promoted config snapshots between local ({}) and remote ({}); \
                 skipping expiry until resolved with `holo backup rm {}` or `holo backup rm {} --remote`",
                local.time,
                l_cfg.canonical_id(),
                r_cfg.canonical_id(),
                local.time,
                local.time,
            );
            found = true;
        }
    }
    found
}

impl SyncOutcome {
    fn completed(
        copy_outcome: CopyBatchOutcome,
        remote_expiry: RemoteExpiryOutcome,
        damaged_local: Vec<String>,
        local_groups: Vec<GroupedRun>,
        verified_local: VerifiedRuns,
    ) -> Self {
        let mut protected_local = copy_outcome.protected_local;
        protected_local.extend(remote_expiry.protect_local);
        Self {
            failed: copy_outcome.failed
                || remote_expiry.failed
                || verified_local.had_verification_error
                || remote_expiry.verification_error,
            uploaded_any: !copy_outcome.uploaded_times.is_empty(),
            protected_local: Some(protected_local),
            unconfirmed_remote: remote_expiry.unconfirmed,
            damaged_local,
            remote_verification_error: remote_expiry.verification_error,
            local_groups,
            verified_local,
        }
    }
}

struct CopyBatchOutcome {
    failed: bool,
    manifest_error: bool,
    uploaded_times: Vec<String>,
    forgot_remote: bool,
    protected_local: BTreeSet<String>,
}

struct RemoteExpiryOutcome {
    failed: bool,
    verification_error: bool,
    unconfirmed: Vec<String>,
    protect_local: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn finalize_remote_expiry(
    restic: &Restic,
    config: &Config,
    host: &str,
    remote_arg: &str,
    remote_groups: &[GroupedRun],
    cached_remote_manifests: &BTreeMap<String, Manifest>,
    policy: RemotePolicy,
    tz: &jiff::tz::TimeZone,
    was_remote_pending: bool,
    copy_outcome: &CopyBatchOutcome,
    prior_verify_error: bool,
    interrupt: &Interrupt,
    summary: Option<&mut Summary>,
) -> Result<RemoteExpiryOutcome> {
    let verified_remote = verify_repo_runs_cached(
        restic,
        config,
        remote_arg,
        remote_groups,
        host,
        Some(cached_remote_manifests),
        Some(interrupt),
    )?;
    let protect_local: Vec<String> = verified_remote
        .runs
        .iter()
        .filter(|run| run.host == host && !run.health.is_finished())
        .map(|run| run.time.clone())
        .collect();
    let verification_error = verified_remote.had_verification_error || prior_verify_error;
    if verification_error {
        warn!("skipping remote expiry because one or more runs could not be verified");
        return Ok(RemoteExpiryOutcome {
            failed: true,
            verification_error: true,
            unconfirmed: Vec::new(),
            protect_local,
        });
    }

    let expired = retention::plan_remote_expiry(&verified_remote.runs, host, policy, tz)?;
    let expired_set: BTreeSet<String> = expired.iter().cloned().collect();
    let needs_remote_prune = was_remote_pending
        || !expired.is_empty()
        || copy_outcome.failed
        || copy_outcome.forgot_remote;
    let expiry_failed = apply_expiry_and_prune(
        restic,
        config,
        remote_arg,
        remote_groups,
        &expired_set,
        host,
        needs_remote_prune,
        true,
        interrupt,
        summary,
    )?;
    if !expiry_failed && !copy_outcome.failed {
        state::clear_prune_pending(config, true)?;
    }
    let unconfirmed = verified_remote
        .runs
        .iter()
        .filter(|run| {
            run.host == host
                && run.health == RunHealth::Incomplete
                && (expiry_failed || !expired_set.contains(&run.time))
        })
        .map(|run| run.time.clone())
        .collect();
    Ok(RemoteExpiryOutcome {
        failed: expiry_failed,
        verification_error: false,
        unconfirmed,
        protect_local,
    })
}

fn prepare_remote_groups(
    restic: &Restic,
    config: &Config,
    remote_target: &RepoTarget,
    local_target: &RepoTarget,
    interrupt: &Interrupt,
) -> Result<Option<Vec<GroupedRun>>> {
    if let Err(err) =
        repo::ensure_initialized(restic, config, remote_target, Some(local_target), interrupt)
    {
        interrupt.check()?;
        warn!(
            "remote repository unavailable: {}",
            crate::restic::sanitize(config, None, restic.password(), &format!("{err:#}"))
        );
        return Ok(None);
    }
    let remote_arg = remote_target.restic_arg();
    if let Err(err) = restic.preflight_locks(config, &remote_arg, interrupt) {
        interrupt.check()?;
        warn!(
            "remote repository lock check failed: {}",
            crate::restic::sanitize(config, None, restic.password(), &format!("{err:#}"))
        );
        return Ok(None);
    }
    match restic.snapshots(config, &remote_arg, Some(interrupt), None) {
        Ok(snaps) => Ok(Some(repo::group_snapshots(snaps.unwrap_or_default()))),
        Err(err) => {
            interrupt.check()?;
            warn!(
                "cannot list remote repository: {}",
                crate::restic::sanitize(config, None, restic.password(), &format!("{err:#}"))
            );
            Ok(None)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RemoteRepair {
    Allowed,
    Refused,
}

#[allow(clippy::too_many_arguments)]
fn resolve_remote_repair(
    restic: &Restic,
    config: &Config,
    remote_arg: &str,
    local_groups: &[GroupedRun],
    remote_groups: &[GroupedRun],
    plan: &PlannedRemoteSync,
    verified_local: &VerifiedRuns,
    has_cross_repo_conflict: bool,
    host: &str,
    interrupt: &Interrupt,
) -> Result<(RemoteRepair, bool, BTreeMap<String, Manifest>)> {
    let mut remote_manifests = plan.confirmed_remote.manifests_by_id.clone();
    let mut verify_error = plan.confirmed_remote.had_verification_error
        || verified_local.had_verification_error
        || has_cross_repo_conflict;
    if !verify_error
        && needs_remote_config_repair(local_groups, remote_groups, &plan.sync_plan.uploads, host)
    {
        let pre_remote = verify_repo_runs_cached(
            restic,
            config,
            remote_arg,
            remote_groups,
            host,
            Some(&remote_manifests),
            Some(interrupt),
        )?;
        remote_manifests.extend(pre_remote.manifests_by_id);
        verify_error |= pre_remote.had_verification_error;
    }
    let repair = if verify_error {
        RemoteRepair::Refused
    } else {
        RemoteRepair::Allowed
    };
    Ok((repair, verify_error, remote_manifests))
}

fn needs_remote_config_repair(
    local_groups: &[GroupedRun],
    remote_groups: &[GroupedRun],
    uploads: &[String],
    host: &str,
) -> bool {
    uploads.iter().any(|run_time| {
        let Some(local_cfg) = local_groups
            .iter()
            .find(|g| g.host == host && g.time == *run_time)
            .and_then(|g| g.config.as_ref())
        else {
            return false;
        };
        let Some(remote_cfg) = remote_groups
            .iter()
            .find(|g| g.host == host && g.time == *run_time)
            .and_then(|g| g.config.as_ref())
        else {
            return false;
        };
        remote_cfg.canonical_id() == local_cfg.canonical_id()
            && !repo::config_matches(local_cfg, remote_cfg)
    })
}

#[allow(clippy::too_many_arguments)]
fn copy_pending_runs(
    restic: &Restic,
    config: &Config,
    host: &str,
    local_arg: &str,
    remote_arg: &str,
    local_groups: &[GroupedRun],
    remote_groups: &mut Vec<GroupedRun>,
    verified_manifests: &BTreeMap<String, Manifest>,
    sync_plan: &retention::RemoteSyncPlan,
    remote_repair: RemoteRepair,
    interrupt: &Interrupt,
) -> Result<CopyBatchOutcome> {
    let mut failed = false;
    let mut manifest_error = false;
    let mut uploaded_times = Vec::new();
    let mut forgot_remote = false;
    let mut protected_local = sync_plan.protected_local.clone();
    for run_time in &sync_plan.uploads {
        interrupt.check()?;
        let Some(local_run) = local_groups
            .iter()
            .find(|g| g.host == host && g.time == *run_time)
        else {
            continue;
        };
        let Some(manifest) = verified_manifests.get(run_time) else {
            warn!("missing verified manifest for run {run_time}; skipping upload and expiry");
            manifest_error = true;
            failed = true;
            continue;
        };
        let remote_run = remote_groups
            .iter()
            .find(|g| g.host == host && g.time == *run_time);
        step!("uploading {run_time}");
        match copy_one_run(
            restic,
            config,
            local_arg,
            remote_arg,
            local_run,
            remote_run,
            manifest,
            remote_repair,
            interrupt,
        ) {
            Ok((updated_groups, did_forget)) => {
                *remote_groups = updated_groups;
                protected_local.remove(run_time);
                uploaded_times.push(run_time.clone());
                forgot_remote |= did_forget;
                done!("uploaded {run_time}");
            }
            Err(err) => {
                interrupt.check()?;
                warn_with_archived_mask(
                    restic,
                    config,
                    local_arg,
                    local_run,
                    &format!("cannot upload run {run_time}"),
                    &format!("{err:#}"),
                    Some(interrupt),
                )?;
                failed = true;
            }
        }
    }
    Ok(CopyBatchOutcome {
        failed,
        manifest_error,
        uploaded_times,
        forgot_remote,
        protected_local,
    })
}

fn record_sync_summary(
    summary: Option<&mut Summary>,
    confirmed_before: &[RepoRun],
    uploaded_now: &[String],
    planned_uploads: &[String],
) {
    if let Some(summary) = summary {
        let mut uploaded_times: BTreeSet<String> = confirmed_before
            .iter()
            .map(|run| run.time.clone())
            .collect();
        uploaded_times.extend(uploaded_now.iter().cloned());
        summary.record_remote_sync(&uploaded_times, planned_uploads);
    }
}

fn ensure_remote_config_compatible(
    run_time: &str,
    local_cfg: &crate::restic::Snapshot,
    remote_run: Option<&GroupedRun>,
    remote_repair: RemoteRepair,
) -> Result<()> {
    let Some(rem) = remote_run else {
        return Ok(());
    };
    anyhow::ensure!(
        rem.extra_configs.is_empty(),
        "remote run {run_time} has conflicting promoted config snapshots"
    );
    if let Some(rem_cfg) = rem.config.as_ref() {
        anyhow::ensure!(
            rem_cfg.canonical_id() == local_cfg.canonical_id(),
            "remote run {run_time} already has a distinct config snapshot ({}) conflicting with local ({})",
            rem_cfg.canonical_id(),
            local_cfg.canonical_id()
        );
        if !repo::config_matches(local_cfg, rem_cfg) {
            anyhow::ensure!(
                remote_repair == RemoteRepair::Allowed,
                "refusing to repair remote config snapshot for run {run_time} because another run could not be verified"
            );
        }
    }
    Ok(())
}

/// Copies missing manifest-authorized `kind:app` snapshots first (never
/// invoking `restic copy` with an empty list and never uploading orphaned or
/// tainted app snapshots absent from `manifest.toml`), verifies them on the
/// remote by `canonical_id` + tags, and copies the promoted `kind:config` last.
#[allow(clippy::too_many_arguments)]
fn copy_one_run(
    restic: &Restic,
    config: &Config,
    local_arg: &str,
    remote_arg: &str,
    local_run: &GroupedRun,
    remote_run: Option<&GroupedRun>,
    manifest: &Manifest,
    remote_repair: RemoteRepair,
    interrupt: &Interrupt,
) -> Result<(Vec<GroupedRun>, bool)> {
    anyhow::ensure!(
        local_run.extra_configs.is_empty(),
        "local run {} has conflicting promoted config snapshots",
        local_run.time
    );
    let cfg = local_run.config.as_ref().ok_or_else(|| {
        anyhow::anyhow!(
            "local run {} has no promoted config snapshot",
            local_run.time
        )
    })?;
    ensure_remote_config_compatible(&local_run.time, cfg, remote_run, remote_repair)?;
    let authorized_apps = authorized_app_snapshots(local_run, manifest)?;
    let missing_apps: Vec<String> = authorized_apps
        .iter()
        .filter(|app| remote_run.is_none_or(|rem| !repo::app_present_in(app, rem)))
        .map(|app| app.snapshot.id.clone())
        .collect();
    if !missing_apps.is_empty() {
        restic.copy(config, remote_arg, local_arg, &missing_apps, interrupt)?;
    }
    let after_apps = restic
        .snapshots(config, remote_arg, Some(interrupt), None)?
        .unwrap_or_default();
    let after_groups = repo::group_snapshots(after_apps);
    let verified_remote = after_groups
        .iter()
        .find(|g| g.host == local_run.host && g.time == local_run.time);
    for app in &authorized_apps {
        anyhow::ensure!(
            verified_remote.is_some_and(|rem| repo::app_present_in(app, rem)),
            "copied app snapshot {} was not confirmed on remote",
            app.app
        );
    }
    let cfg_already = verified_remote.is_some_and(|rem| {
        rem.extra_configs.is_empty()
            && rem
                .config
                .as_ref()
                .is_some_and(|rem_cfg| repo::config_matches(cfg, rem_cfg))
    });
    let mut forgot_remote = false;
    if !cfg_already {
        ensure_remote_config_compatible(&local_run.time, cfg, verified_remote, remote_repair)?;
        if let Some(rem_cfg) = verified_remote.and_then(|rem| rem.config.as_ref()) {
            restic.forget(
                config,
                remote_arg,
                std::slice::from_ref(&rem_cfg.id),
                None,
                interrupt,
            )?;
            forgot_remote = true;
        }
        restic.copy(
            config,
            remote_arg,
            local_arg,
            std::slice::from_ref(&cfg.id),
            interrupt,
        )?;
    }
    let final_snaps = restic
        .snapshots(config, remote_arg, Some(interrupt), None)?
        .unwrap_or_default();
    let final_groups = repo::group_snapshots(final_snaps);
    let confirmed = final_groups
        .iter()
        .find(|g| g.host == local_run.host && g.time == local_run.time);
    let config_ok = confirmed.is_some_and(|rem| {
        rem.extra_configs.is_empty()
            && rem
                .config
                .as_ref()
                .is_some_and(|rem_cfg| repo::config_matches(cfg, rem_cfg))
    });
    let apps_ok = authorized_apps
        .iter()
        .all(|app| confirmed.is_some_and(|rem| repo::app_present_in(app, rem)));
    anyhow::ensure!(
        config_ok && apps_ok,
        "copied run {} was not confirmed complete on remote",
        local_run.time
    );
    Ok((final_groups, forgot_remote))
}

/// Manifest-verified upload status of a local run relative to its remote copy.
pub(crate) struct RunUploadCheck {
    pub place: UploadPlace,
    pub local_complete: bool,
    pub had_error: bool,
}

/// Verifies `local_run` against `remote_run` using manifest-authoritative
/// completed-app identities rather than snapshot counts alone.
///
/// - When `local_run` has a promoted `kind:config` snapshot, reads
///   `/manifest.toml` from `local_arg` (even when `complete_apps` is `0`) and
///   checks exact completed-app agreement against BOTH `local_run`
///   (`local_complete`) and `remote_run` (`place`).
/// - When `local_run` has lost its `kind:config` snapshot (e.g., an interrupted
///   two-phase expiry/remove), verifies `remote_run` against remote's own
///   promoted `/manifest.toml` so complete remote copies stay confirmed and
///   display as `local+remote`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn inspect_upload_status(
    restic: &Restic,
    config: &Config,
    local_arg: &str,
    remote_arg: Option<&str>,
    local_run: &GroupedRun,
    remote_run: Option<&GroupedRun>,
    interrupt: Option<&Interrupt>,
) -> Result<RunUploadCheck> {
    inspect_upload_status_cached(
        restic, config, local_arg, remote_arg, local_run, remote_run, None, interrupt,
    )
}

#[allow(clippy::too_many_arguments)]
fn inspect_upload_status_cached(
    restic: &Restic,
    config: &Config,
    local_arg: &str,
    remote_arg: Option<&str>,
    local_run: &GroupedRun,
    remote_run: Option<&GroupedRun>,
    cached_local_manifest: Option<&Manifest>,
    interrupt: Option<&Interrupt>,
) -> Result<RunUploadCheck> {
    let remote = remote_run.filter(|rem| has_any_snapshot(rem));
    if let Some(l_cfg) = local_run.config.as_ref() {
        return inspect_with_local_config(
            restic,
            config,
            local_arg,
            local_run,
            l_cfg,
            remote,
            cached_local_manifest,
            interrupt,
        );
    }
    let Some(remote) = remote else {
        return Ok(RunUploadCheck {
            place: UploadPlace::LocalOnly,
            local_complete: false,
            had_error: false,
        });
    };
    let check = inspect_remote_only_with_status(restic, config, remote_arg, remote, interrupt)?;
    Ok(RunUploadCheck {
        place: check.place,
        local_complete: false,
        had_error: check.had_error,
    })
}

fn has_any_snapshot(run: &GroupedRun) -> bool {
    run.config.is_some()
        || !run.extra_configs.is_empty()
        || !run.pending_configs.is_empty()
        || !run.apps.is_empty()
}

fn unverified_local_check(remote: Option<&GroupedRun>, had_error: bool) -> RunUploadCheck {
    RunUploadCheck {
        place: if remote.is_some() {
            UploadPlace::RemoteIncomplete
        } else {
            UploadPlace::LocalOnly
        },
        local_complete: false,
        had_error,
    }
}

fn classify_with_manifest(
    local_run: &GroupedRun,
    l_cfg: &crate::restic::Snapshot,
    tags: &repo::ConfigSummaryTags,
    remote: Option<&GroupedRun>,
    manifest: &Manifest,
) -> RunUploadCheck {
    let local_complete = run_matches_manifest_apps(local_run, manifest, tags);
    let place = match remote {
        None => UploadPlace::LocalOnly,
        Some(rem) => {
            let cfg_ok = rem.host == local_run.host
                && rem.extra_configs.is_empty()
                && rem
                    .config
                    .as_ref()
                    .is_some_and(|r_cfg| repo::config_matches(l_cfg, r_cfg));
            if cfg_ok && run_matches_manifest_apps(rem, manifest, tags) {
                UploadPlace::Synced
            } else {
                UploadPlace::RemoteIncomplete
            }
        }
    };
    RunUploadCheck {
        place,
        local_complete,
        had_error: false,
    }
}

#[allow(clippy::too_many_arguments)]
fn inspect_with_local_config(
    restic: &Restic,
    config: &Config,
    local_arg: &str,
    local_run: &GroupedRun,
    l_cfg: &crate::restic::Snapshot,
    remote: Option<&GroupedRun>,
    cached_local_manifest: Option<&Manifest>,
    interrupt: Option<&Interrupt>,
) -> Result<RunUploadCheck> {
    if !local_run.extra_configs.is_empty() {
        return Ok(unverified_local_check(remote, true));
    }
    let Some(tags) = local_run.config_tags.as_ref() else {
        return Ok(unverified_local_check(remote, false));
    };
    if let Some(manifest) = cached_local_manifest {
        return Ok(classify_with_manifest(
            local_run, l_cfg, tags, remote, manifest,
        ));
    }
    match read_manifest_from_repo(
        restic,
        config,
        local_arg,
        &l_cfg.id,
        &local_run.time,
        interrupt,
    ) {
        Ok(manifest) => Ok(classify_with_manifest(
            local_run, l_cfg, tags, remote, &manifest,
        )),
        Err(err) => {
            if let Some(interrupt) = interrupt {
                interrupt.check()?;
            }
            warn!(
                "could not read authorized apps for run {}: {err:#}",
                local_run.time
            );
            Ok(unverified_local_check(remote, true))
        }
    }
}

pub(crate) fn inspect_remote_only_completeness(
    restic: &Restic,
    config: &Config,
    remote_arg: Option<&str>,
    remote: &GroupedRun,
    interrupt: Option<&Interrupt>,
) -> Result<UploadPlace> {
    Ok(inspect_remote_only_with_status(restic, config, remote_arg, remote, interrupt)?.place)
}

struct RemoteOnlyCheck {
    place: UploadPlace,
    had_error: bool,
    manifest: Option<(String, Manifest)>,
}

fn inspect_remote_only_with_status(
    restic: &Restic,
    config: &Config,
    remote_arg: Option<&str>,
    remote: &GroupedRun,
    interrupt: Option<&Interrupt>,
) -> Result<RemoteOnlyCheck> {
    let incomplete = |had_error| RemoteOnlyCheck {
        place: UploadPlace::RemoteIncomplete,
        had_error,
        manifest: None,
    };
    let Some(r_cfg) = remote.config.as_ref() else {
        return Ok(incomplete(false));
    };
    if !remote.extra_configs.is_empty() || remote.state() == repo::RunState::Incomplete {
        return Ok(incomplete(false));
    }
    let Some(tags) = remote.config_tags.as_ref() else {
        return Ok(incomplete(false));
    };
    let Some(remote_arg) = remote_arg else {
        return Ok(incomplete(false));
    };
    match read_manifest_from_repo(
        restic,
        config,
        remote_arg,
        &r_cfg.id,
        &remote.time,
        interrupt,
    ) {
        Ok(manifest) => {
            let place = if run_matches_manifest_apps(remote, &manifest, tags) {
                UploadPlace::Synced
            } else {
                UploadPlace::RemoteIncomplete
            };
            Ok(RemoteOnlyCheck {
                place,
                had_error: false,
                manifest: Some((r_cfg.id.clone(), manifest)),
            })
        }
        Err(err) => {
            if let Some(interrupt) = interrupt {
                interrupt.check()?;
            }
            warn!(
                "could not verify remote manifest for run {}: {err:#}",
                remote.time
            );
            Ok(incomplete(true))
        }
    }
}

fn read_manifest_from_repo(
    restic: &Restic,
    config: &Config,
    repo_arg: &str,
    cfg_snap_id: &str,
    run_time: &str,
    interrupt: Option<&Interrupt>,
) -> Result<Manifest> {
    let raw = restic
        .dump(config, repo_arg, cfg_snap_id, "/manifest.toml", interrupt)
        .with_context(|| format!("read manifest.toml for run {run_time}"))?;
    let text = std::str::from_utf8(&raw).context("manifest.toml is not UTF-8")?;
    Manifest::parse(text)
}

enum ManifestAppsCheck {
    Complete,
    IdentityMismatch,
    MissingApp(String),
    SummaryTagMismatch,
    MalformedOrCountMismatch,
}

fn check_manifest_apps(
    run: &GroupedRun,
    manifest: &Manifest,
    tags: &repo::ConfigSummaryTags,
) -> ManifestAppsCheck {
    if manifest.host != run.host || manifest.time != run.time {
        return ManifestAppsCheck::IdentityMismatch;
    }
    if *tags != crate::config_snapshot::expected_summary_tags(manifest) {
        return ManifestAppsCheck::SummaryTagMismatch;
    }
    let mut matched = 0usize;
    for archive in manifest
        .archives
        .iter()
        .filter(|a| a.kind == Kind::App && a.status == Status::Complete)
    {
        let Some(stack) = archive.stack.as_deref() else {
            return ManifestAppsCheck::MalformedOrCountMismatch;
        };
        let Some(canonical) = archive.expected_canonical_id() else {
            return ManifestAppsCheck::MalformedOrCountMismatch;
        };
        if run.find_app(&archive.name, stack, canonical).is_none() {
            return ManifestAppsCheck::MissingApp(archive.name.clone());
        }
        matched += 1;
    }
    if matched == tags.complete_apps {
        ManifestAppsCheck::Complete
    } else {
        ManifestAppsCheck::MalformedOrCountMismatch
    }
}

pub(crate) fn run_matches_manifest_apps(
    run: &GroupedRun,
    manifest: &Manifest,
    tags: &repo::ConfigSummaryTags,
) -> bool {
    matches!(
        check_manifest_apps(run, manifest, tags),
        ManifestAppsCheck::Complete
    )
}

#[derive(Default)]
pub(crate) struct VerifiedRuns {
    pub runs: Vec<RepoRun>,
    pub mismatches: Vec<(String, String)>,
    pub manifests: BTreeMap<String, Manifest>,
    pub manifests_by_id: BTreeMap<String, Manifest>,
    pub had_verification_error: bool,
}

/// Verifies every promoted run of `host` in `groups` against `/manifest.toml`
/// in `repo_arg` (including `complete_apps == 0` and count-incomplete promoted
/// runs), downgrading proven mismatches to `RunHealth::Incomplete` and
/// transient manifest read failures or conflicting promoted configs to
/// `RunHealth::Unverified` (setting `had_verification_error` so callers
/// suppress destructive expiry).
pub(crate) fn verify_repo_runs(
    restic: &Restic,
    config: &Config,
    repo_arg: &str,
    groups: &[GroupedRun],
    host: &str,
    interrupt: Option<&Interrupt>,
) -> Result<VerifiedRuns> {
    verify_repo_runs_cached(restic, config, repo_arg, groups, host, None, interrupt)
}

fn verify_repo_runs_cached(
    restic: &Restic,
    config: &Config,
    repo_arg: &str,
    groups: &[GroupedRun],
    host: &str,
    cached_by_id: Option<&BTreeMap<String, Manifest>>,
    interrupt: Option<&Interrupt>,
) -> Result<VerifiedRuns> {
    let mut verified = VerifiedRuns::default();
    verified.runs.reserve(groups.len());
    for group in groups {
        let mut run = group.to_repo_run();
        if group.host == host
            && let Some(cfg) = group.config.as_ref()
        {
            verify_one_promoted_run(
                restic,
                config,
                repo_arg,
                group,
                cfg,
                cached_by_id.and_then(|map| map.get(&cfg.id)),
                &mut run,
                &mut verified,
                interrupt,
            )?;
        }
        verified.runs.push(run);
    }
    Ok(verified)
}

#[allow(clippy::too_many_arguments)]
fn verify_one_promoted_run(
    restic: &Restic,
    config: &Config,
    repo_arg: &str,
    group: &GroupedRun,
    cfg: &crate::restic::Snapshot,
    cached_manifest: Option<&Manifest>,
    run: &mut RepoRun,
    verified: &mut VerifiedRuns,
    interrupt: Option<&Interrupt>,
) -> Result<()> {
    if !group.extra_configs.is_empty() {
        let rm_hint = if repo_arg.starts_with("rclone:") {
            format!("holo backup rm {} --remote", group.time)
        } else {
            format!("holo backup rm {}", group.time)
        };
        warn!(
            "run {} has multiple conflicting promoted config snapshots; skipping expiry until resolved with `{rm_hint}`",
            group.time
        );
        run.health = RunHealth::Unverified;
        verified.had_verification_error = true;
        return Ok(());
    }
    let Some(tags) = group.config_tags.as_ref() else {
        run.health = RunHealth::Incomplete;
        verified.mismatches.push((
            group.time.clone(),
            "unreadable config summary tags".to_owned(),
        ));
        return Ok(());
    };
    let manifest_res = match cached_manifest {
        Some(manifest) => Ok(manifest.clone()),
        None => read_manifest_from_repo(restic, config, repo_arg, &cfg.id, &group.time, interrupt),
    };
    match manifest_res {
        Ok(manifest) => {
            if let Some(reason) = manifest_mismatch_reason(group, &manifest, tags) {
                run.health = RunHealth::Incomplete;
                verified.mismatches.push((group.time.clone(), reason));
            }
            verified
                .manifests_by_id
                .insert(cfg.id.clone(), manifest.clone());
            verified.manifests.insert(group.time.clone(), manifest);
        }
        Err(err) => {
            if let Some(interrupt) = interrupt {
                interrupt.check()?;
            }
            warn!("could not verify manifest for run {}: {err:#}", group.time);
            run.health = RunHealth::Unverified;
            verified.had_verification_error = true;
        }
    }
    Ok(())
}

fn manifest_mismatch_reason(
    group: &GroupedRun,
    manifest: &Manifest,
    tags: &repo::ConfigSummaryTags,
) -> Option<String> {
    match check_manifest_apps(group, manifest, tags) {
        ManifestAppsCheck::Complete => None,
        ManifestAppsCheck::IdentityMismatch => {
            Some("manifest host or timestamp does not match run tags".to_owned())
        }
        ManifestAppsCheck::MissingApp(app) => Some(format!("missing manifest app `{app}`")),
        ManifestAppsCheck::SummaryTagMismatch => {
            Some("config summary tags do not match manifest".to_owned())
        }
        ManifestAppsCheck::MalformedOrCountMismatch => {
            Some("manifest completed apps do not match snapshots".to_owned())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn warn_damaged_unconfirmed_locals(
    restic: &Restic,
    config: &Config,
    local_arg: &str,
    local_groups: &[GroupedRun],
    mismatches: &[(String, String)],
    confirmed_times: &BTreeSet<&str>,
    host: &str,
    interrupt: &Interrupt,
) -> Result<Vec<String>> {
    let mut damaged = Vec::new();
    for (time, detail) in mismatches {
        if confirmed_times.contains(time.as_str()) {
            continue;
        }
        if let Some(group) = local_groups
            .iter()
            .find(|g| g.host == host && g.time == *time)
        {
            warn_with_archived_mask(
                restic,
                config,
                local_arg,
                group,
                &format!("cannot upload run {time}"),
                detail,
                Some(interrupt),
            )?;
        }
        damaged.push(time.clone());
    }
    Ok(damaged)
}

fn warn_with_archived_mask(
    restic: &Restic,
    config: &Config,
    repo_arg: &str,
    run: &GroupedRun,
    prefix: &str,
    detail: &str,
    interrupt: Option<&Interrupt>,
) -> Result<()> {
    let Some(cfg) = run.config.as_ref() else {
        warn!("{prefix}: {detail}");
        return Ok(());
    };
    if let Ok(secrets) =
        crate::config_snapshot::snapshot_env_secrets(restic, config, repo_arg, &cfg.id, interrupt)
    {
        let _archived_mask = holo_log::mask_secrets(secrets);
        warn!("{prefix}: {detail}");
    } else {
        if let Some(interrupt) = interrupt {
            interrupt.check()?;
        }
        warn!("{prefix}: archived environment could not be read to safely display error details");
    }
    Ok(())
}

fn authorized_app_snapshots<'a>(
    local_run: &'a GroupedRun,
    manifest: &Manifest,
) -> Result<Vec<&'a AppSnapshot>> {
    let mut authorized = Vec::new();
    for archive in manifest
        .archives
        .iter()
        .filter(|a| a.kind == Kind::App && a.status == Status::Complete)
    {
        let stack = archive
            .stack
            .as_deref()
            .with_context(|| format!("manifest app `{}` has no stack", archive.name))?;
        let canonical = archive
            .expected_canonical_id()
            .with_context(|| format!("manifest app `{}` has no snapshot ID", archive.name))?;
        let app_snap = local_run
            .apps
            .iter()
            .find(|entry| {
                entry.app == archive.name
                    && entry.stack == stack
                    && (entry.snapshot.canonical_id() == canonical
                        || entry.snapshot.id == canonical)
            })
            .with_context(|| {
                format!(
                    "manifest app `{}` ({canonical}) is missing from local run {}",
                    archive.name, local_run.time
                )
            })?;
        authorized.push(app_snap);
    }
    Ok(authorized)
}

/// Two-phase crash-safe expiry + optional `restic prune --max-unused 5%`.
/// Phase 1 forgets `kind:config` snapshots first (unpublishing expired runs
/// atomically); Phase 2 forgets remaining `kind:app` snapshots (and redundant
/// `state:pending` siblings) and prunes when `needs_prune` is true.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_expiry_and_prune(
    restic: &Restic,
    config: &Config,
    repo_arg: &str,
    groups: &[GroupedRun],
    expired: &BTreeSet<String>,
    host: &str,
    needs_prune: bool,
    is_remote: bool,
    interrupt: &Interrupt,
    summary: Option<&mut Summary>,
) -> Result<bool> {
    let (failed, expired_names) = run_expiry_and_prune(&ExpiryRun {
        restic,
        config,
        repo_arg,
        groups,
        expired,
        host,
        needs_prune,
        is_remote,
        interrupt,
    })?;
    if !failed {
        log_expired_runs(&expired_names, is_remote, summary);
    }
    Ok(failed)
}

/// Parameters for unpublishing, forgetting, and pruning one explicit run.
pub(crate) struct RemoveRun<'a> {
    pub restic: &'a Restic,
    pub config: &'a Config,
    pub target: &'a RepoTarget,
    pub groups: &'a [GroupedRun],
    pub run: &'a str,
    pub host: &'a str,
    pub interrupt: &'a Interrupt,
}

/// Unpublishes, forgets, and prunes a single explicit `run` of `host` for
/// `holo backup rm`, without emitting the retention-expiry `note!` line.
pub(crate) fn remove_run_and_prune(req: &RemoveRun<'_>) -> Result<bool> {
    let expired = BTreeSet::from([req.run.to_owned()]);
    let repo_arg = req.target.restic_arg();
    let (failed, _) = run_expiry_and_prune(&ExpiryRun {
        restic: req.restic,
        config: req.config,
        repo_arg: &repo_arg,
        groups: req.groups,
        expired: &expired,
        host: req.host,
        needs_prune: true,
        is_remote: req.target.is_remote(),
        interrupt: req.interrupt,
    })?;
    Ok(failed)
}

struct ExpiryRun<'a> {
    restic: &'a Restic,
    config: &'a Config,
    repo_arg: &'a str,
    groups: &'a [GroupedRun],
    expired: &'a BTreeSet<String>,
    host: &'a str,
    needs_prune: bool,
    is_remote: bool,
    interrupt: &'a Interrupt,
}

fn run_expiry_and_prune(req: &ExpiryRun<'_>) -> Result<(bool, Vec<String>)> {
    let (config_ids, app_ids, expired_names) =
        collect_expiry_ids(req.groups, req.expired, req.host);
    let will_forget = !config_ids.is_empty() || !app_ids.is_empty();
    if will_forget {
        state::mark_prune_pending(req.config, req.is_remote)?;
    }
    let needs_prune = req.needs_prune || will_forget;
    if !config_ids.is_empty()
        && let Err(err) =
            req.restic
                .forget(req.config, req.repo_arg, &config_ids, None, req.interrupt)
    {
        req.interrupt.check()?;
        warn!(
            "cannot forget expired config snapshots: {}",
            crate::restic::sanitize(req.config, None, req.restic.password(), &format!("{err:#}"))
        );
        return Ok((true, Vec::new()));
    }
    if let Err(err) = finish_phase2(
        req.restic,
        req.config,
        req.repo_arg,
        &app_ids,
        needs_prune,
        req.interrupt,
    ) {
        req.interrupt.check()?;
        warn!(
            "cannot prune expired snapshots: {}",
            crate::restic::sanitize(req.config, None, req.restic.password(), &format!("{err:#}"))
        );
        return Ok((true, Vec::new()));
    }
    Ok((false, expired_names))
}

struct ConfirmedRemote {
    runs: Vec<RepoRun>,
    manifests_by_id: BTreeMap<String, Manifest>,
    had_verification_error: bool,
}

/// Filters `remote_groups` down to remote runs of `host` that are genuinely
/// confirmed against their manifest (using local's manifest when a matching
/// local run exists, or remote's own manifest when remote-only).
#[allow(clippy::too_many_arguments)]
fn confirmed_remote_runs(
    restic: &Restic,
    config: &Config,
    local_arg: &str,
    remote_arg: &str,
    local_groups: &[GroupedRun],
    remote_groups: &[GroupedRun],
    local_manifests: &BTreeMap<String, Manifest>,
    host: &str,
    interrupt: Option<&Interrupt>,
) -> Result<ConfirmedRemote> {
    let mut confirmed = Vec::new();
    let mut manifests_by_id = BTreeMap::new();
    let mut had_verification_error = false;
    for remote_run in remote_groups.iter().filter(|run| run.host == host) {
        if !remote_run.is_published() {
            continue;
        }
        let (synced, had_err) = if let Some(local_run) = local_groups.iter().find(|local| {
            local.host == remote_run.host && local.time == remote_run.time && local.config.is_some()
        }) {
            let check = inspect_upload_status_cached(
                restic,
                config,
                local_arg,
                Some(remote_arg),
                local_run,
                Some(remote_run),
                local_manifests.get(&local_run.time),
                interrupt,
            )?;
            (check.place == UploadPlace::Synced, check.had_error)
        } else {
            let check = inspect_remote_only_with_status(
                restic,
                config,
                Some(remote_arg),
                remote_run,
                interrupt,
            )?;
            if let Some((snap_id, manifest)) = check.manifest {
                manifests_by_id.insert(snap_id, manifest);
            }
            (check.place == UploadPlace::Synced, check.had_error)
        };
        had_verification_error |= had_err;
        if synced {
            confirmed.push(remote_run.to_repo_run());
        }
    }
    Ok(ConfirmedRemote {
        runs: confirmed,
        manifests_by_id,
        had_verification_error,
    })
}

fn collect_expiry_ids(
    groups: &[GroupedRun],
    expired: &BTreeSet<String>,
    host: &str,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut config_ids = Vec::new();
    let mut app_ids = Vec::new();
    let mut expired_names = Vec::new();
    for group in groups.iter().filter(|g| g.host == host) {
        if expired.contains(&group.time) {
            config_ids.extend(group.config_snapshot_ids());
            app_ids.extend(group.app_snapshot_ids());
            expired_names.push(group.time.clone());
        } else if group.config.is_some() && !group.pending_configs.is_empty() {
            app_ids.extend(group.pending_configs.iter().map(|s| s.id.clone()));
        }
    }
    expired_names.sort();
    (config_ids, app_ids, expired_names)
}

fn finish_phase2(
    restic: &Restic,
    config: &Config,
    repo_arg: &str,
    app_ids: &[String],
    needs_prune: bool,
    interrupt: &Interrupt,
) -> Result<()> {
    let prune_spec = needs_prune.then_some(DEFAULT_MAX_UNUSED);
    if !app_ids.is_empty() {
        restic
            .forget(config, repo_arg, app_ids, prune_spec, interrupt)
            .map(drop)
    } else if let Some(max_unused) = prune_spec {
        restic
            .prune(config, repo_arg, max_unused, false, interrupt)
            .map(drop)
    } else {
        Ok(())
    }
}

fn log_expired_runs(expired_names: &[String], is_remote: bool, mut summary: Option<&mut Summary>) {
    for name in expired_names {
        if is_remote {
            note!("removed run {name} from the remote");
            if let Some(summary) = summary.as_deref_mut() {
                summary.removed_remote += 1;
            }
        } else {
            note!("removed run {name}");
            if let Some(summary) = summary.as_deref_mut() {
                summary.record_local_removal(name);
            }
        }
    }
}

fn note_other_hosts(other_hosts: &[(String, String)]) {
    for (time, host) in other_hosts {
        detail!("keeping run {time}: it belongs to host {host}");
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::*;
    use crate::manifest::{Archive, MANIFEST_FORMAT};
    use crate::repo::ConfigSummaryTags;
    use crate::restic::Snapshot;

    const FAKE_MAINT_RESTIC: &str = r#"#!/bin/sh
state="$FAKE_MAINT_STATE"
repo=""
while [ $# -gt 0 ]; do
  case "$1" in
    -r) repo="$2"; shift 2 ;;
    --password-file) shift 2 ;;
    --no-cache|--quiet) shift ;;
    *) break ;;
  esac
done
case "$repo" in
  rclone:*) scope="remote" ;;
  *) scope="local" ;;
esac
snaps_file="$state/$scope.snaps.ndjson"
ops_log="$state/ops.log"
cmd="$1"; shift

emit_snaps() {
  if [ ! -f "$snaps_file" ]; then
    printf '[]\n'
    return 0
  fi
  printf '['
  first=1
  while IFS='	' read -r _id json; do
    [ -z "$json" ] && continue
    if [ "$first" = 1 ]; then
      first=0
    else
      printf ','
    fi
    printf '%s' "$json"
  done < "$snaps_file"
  printf ']\n'
}

case "$cmd" in
  cat)
    [ "$1" = config ] || exit 1
    if [ -f "$state/fail_init_$scope" ]; then
      printf 'init failed\n' >&2; exit 1
    fi
    if [ -f "$state/missing_$scope" ]; then
      exit 10
    fi
    printf '{"version":2,"id":"rid-%s"}\n' "$scope"
    exit 0 ;;
  init)
    printf 'init|%s\n' "$scope" >> "$ops_log"
    if [ -f "$state/fail_init_$scope" ]; then
      printf 'init failed\n' >&2; exit 1
    fi
    : > "$snaps_file"
    exit 0 ;;
  unlock)
    printf 'unlock|%s\n' "$scope" >> "$ops_log"
    if [ -f "$state/fail_lock_$scope" ]; then
      printf 'unlock failed\n' >&2; exit 1
    fi
    exit 0 ;;
  list)
    printf 'locks|%s\n' "$scope" >> "$ops_log"
    [ -f "$state/active_lock_$scope" ] && printf 'lock-1\n'
    exit 0 ;;
  snapshots)
    if [ -f "$state/fail_snaps_$scope" ]; then
      printf 'snaps failed\n' >&2; exit 1
    fi
    emit_snaps
    exit 0 ;;
  dump)
    [ "$1" = "--no-lock" ] && shift
    snap_id="$1"; file_path="$2"
    if [ "$file_path" = "/manifest.toml" ]; then
      target="$state/manifests/$snap_id.toml"
    else
      target="$state/envs/$snap_id.toml"
    fi
    if [ -f "$target" ]; then
      /bin/cat "$target"
      exit 0
    fi
    printf 'missing %s for %s\n' "$file_path" "$snap_id" >&2
    exit 1 ;;
  ls)
    [ "$1" = "--no-lock" ] && shift
    [ "$1" = "--json" ] && shift
    snap_id="$1"
    if [ -f "$state/envs/$snap_id.toml" ]; then
      printf '{"message_type":"node","path":"/config/env.toml","type":"file","size":10}\n'
      exit 0
    fi
    if [ -f "$state/manifests/$snap_id.toml" ]; then
      printf '{"message_type":"node","path":"/manifest.toml","type":"file","size":10}\n'
      exit 0
    fi
    printf 'ls failed for %s\n' "$snap_id" >&2
    exit 1 ;;
  copy)
    ids=""
    while [ $# -gt 0 ]; do
      case "$1" in
        --from-repo|--from-password-file|--compression|--pack-size) shift 2 ;;
        *) ids="$ids $1"; shift ;;
      esac
    done
    ids="${ids# }"
    printf 'copy|%s|%s\n' "$scope" "$ids" >> "$ops_log"
    if [ -f "$state/fail_copy" ]; then
      printf 'copy failed\n' >&2; exit 1
    fi
    if [ ! -f "$state/skip_copy_mutate" ]; then
      for wanted in $ids; do
        while IFS='	' read -r sid json; do
          if [ "$sid" = "$wanted" ]; then
            printf '%s\t%s\n' "$sid" "$json" >> "$snaps_file"
          fi
        done < "$state/local.snaps.ndjson"
      done
    fi
    if [ -f "$state/extra_cfg_on_copy" ] && [ "$ids" = "lc2" ]; then
      /bin/cat "$state/extra_cfg_on_copy" >> "$snaps_file"
    fi
    exit 0 ;;
  forget)
    prune="noprune"
    ids=""
    while [ $# -gt 0 ]; do
      case "$1" in
        --retry-lock|--max-unused|--compression|--pack-size) shift 2 ;;
        --prune) prune="prune"; shift ;;
        *) ids="$ids $1"; shift ;;
      esac
    done
    ids="${ids# }"
    printf 'forget|%s|%s|%s\n' "$scope" "$prune" "$ids" >> "$ops_log"
    if [ "$prune" = "noprune" ] && [ -f "$state/fail_forget_p1_$scope" ]; then
      printf 'phase1 failed\n' >&2; exit 1
    fi
    if [ "$prune" = "prune" ] && [ -f "$state/fail_forget_p2_$scope" ]; then
      printf 'phase2 failed\n' >&2; exit 1
    fi
    if [ -f "$snaps_file" ]; then
      tmp="$snaps_file.tmp"
      : > "$tmp"
      while IFS='	' read -r sid json; do
        drop_it=0
        for wanted in $ids; do
          [ "$sid" = "$wanted" ] && drop_it=1
        done
        [ "$drop_it" = 0 ] && printf '%s\t%s\n' "$sid" "$json" >> "$tmp"
      done < "$snaps_file"
      /bin/mv "$tmp" "$snaps_file"
    fi
    exit 0 ;;
  prune)
    printf 'prune|%s\n' "$scope" >> "$ops_log"
    if [ -f "$state/fail_prune_$scope" ]; then
      printf 'prune failed\n' >&2; exit 1
    fi
    exit 0 ;;
esac
exit 1
"#;

    fn make_snap(id: &str, orig: Option<&str>, host: &str, tags: &[&str]) -> Snapshot {
        Snapshot {
            id: id.to_owned(),
            original: orig.map(str::to_owned),
            hostname: host.to_owned(),
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
            summary: None,
        }
    }

    fn make_app_snap(
        app: &str,
        stack: &str,
        id: &str,
        orig: Option<&str>,
        host: &str,
        run: &str,
    ) -> AppSnapshot {
        let mut tags = repo::build_app_tags(run, app, stack, "live");
        tags.push("extra".to_owned());
        AppSnapshot {
            app: app.to_owned(),
            stack: stack.to_owned(),
            mode: "live".to_owned(),
            snapshot: Snapshot {
                id: id.to_owned(),
                original: orig.map(str::to_owned),
                hostname: host.to_owned(),
                tags,
                summary: None,
            },
        }
    }

    fn make_cfg_snap(
        id: &str,
        orig: Option<&str>,
        host: &str,
        run: &str,
        apps: usize,
        bytes: u64,
    ) -> Snapshot {
        Snapshot {
            id: id.to_owned(),
            original: orig.map(str::to_owned),
            hostname: host.to_owned(),
            tags: vec![
                repo::TAG_HOLO.to_owned(),
                format!("run:{run}"),
                repo::TAG_KIND_CONFIG.to_owned(),
                repo::TAG_STATE_COMPLETE.to_owned(),
                format!("apps:{apps}"),
                format!("complete_apps:{apps}"),
                format!("bytes:{bytes}"),
                format!("modes:{}", if apps == 0 { "none" } else { "live" }),
            ],
            summary: None,
        }
    }

    fn make_cfg_tags(apps: usize, bytes: u64) -> ConfigSummaryTags {
        ConfigSummaryTags {
            state: repo::RunState::Complete,
            apps_total: apps,
            complete_apps: apps,
            logical_bytes: bytes,
            modes: if apps == 0 {
                Vec::new()
            } else {
                vec!["live".to_owned()]
            },
        }
    }

    fn make_manifest(host: &str, run: &str, apps: &[(&str, &str, &str)]) -> Manifest {
        let archives = apps
            .iter()
            .map(|&(name, stack, canonical)| Archive {
                kind: Kind::App,
                name: name.to_owned(),
                stack: Some(stack.to_owned()),
                mode: "live".to_owned(),
                snapshot_id: Some(canonical.to_owned()),
                canonical_id: Some(canonical.to_owned()),
                size: 10,
                bytes_read: 100,
                files: 1,
                warnings: 0,
                rules: Vec::new(),
                skipped: Vec::new(),
                status: Status::Complete,
                error: None,
                failure_stage: None,
            })
            .collect();
        Manifest {
            format: MANIFEST_FORMAT,
            version: "0.32.0".to_owned(),
            time: run.to_owned(),
            host: host.to_owned(),
            data_dir: PathBuf::from("/data"),
            stacks_dir: None,
            default_stacks_dir: true,
            uid: 1000,
            gid: 1000,
            stacks: Vec::new(),
            archives,
        }
    }

    fn make_group(host: &str, run: &str, cfg_id: &str, app_id: &str) -> GroupedRun {
        GroupedRun {
            host: host.to_owned(),
            time: run.to_owned(),
            config: Some(make_cfg_snap(cfg_id, None, host, run, 1, 100)),
            config_tags: Some(make_cfg_tags(1, 100)),
            extra_configs: Vec::new(),
            pending_configs: Vec::new(),
            apps: vec![make_app_snap("plex", "media", app_id, None, host, run)],
        }
    }

    fn snap_ndjson_line(id: &str, orig: Option<&str>, host: &str, tags: &[String]) -> String {
        let obj = serde_json::json!({
            "id": id,
            "original": orig,
            "hostname": host,
            "tags": tags,
        });
        format!("{id}\t{obj}\n")
    }

    fn write_run_to_store(
        state: &Path,
        scope: &str,
        host: &str,
        run: &str,
        cfg_id: &str,
        app_id: &str,
        write_manifest: bool,
    ) {
        let app_tags = repo::build_app_tags(run, "plex", "media", "live");
        let cfg_tags = make_cfg_snap(cfg_id, None, host, run, 1, 100).tags;
        let snaps_path = state.join(format!("{scope}.snaps.ndjson"));
        let mut content = fs::read_to_string(&snaps_path).unwrap_or_default();
        content.push_str(&snap_ndjson_line(app_id, None, host, &app_tags));
        content.push_str(&snap_ndjson_line(cfg_id, None, host, &cfg_tags));
        fs::write(snaps_path, content).unwrap();
        if write_manifest {
            let manifests = state.join("manifests");
            fs::create_dir_all(&manifests).unwrap();
            let manifest = make_manifest(host, run, &[("plex", "media", app_id)]);
            fs::write(
                manifests.join(format!("{cfg_id}.toml")),
                toml::to_string(&manifest).unwrap(),
            )
            .unwrap();
        }
    }

    fn read_ops(state: &Path) -> Vec<String> {
        fs::read_to_string(state.join("ops.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn spawn_maint_probe(test_name: &str, probe_env: &str, extra_envs: &[(&str, &str)]) {
        let exe = std::env::current_exe().unwrap();
        let mut cmd = Command::new(&exe);
        cmd.args(["--exact", test_name, "--nocapture", "--test-threads=1"])
            .env_clear()
            .env(probe_env, crate::test_support::probe_token());
        for &(k, v) in extra_envs {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn detect_cross_repo_conflicts_and_needs_remote_repair_filter_accurately() {
        let t1 = "20261219T030000Z";
        let t2 = "20261220T030000Z";
        let local = vec![
            make_group("other", t1, "lo", "ao"),
            make_group("host-a", t1, "lc1", "la1"),
            make_group("host-a", t2, "lc2", "la2"),
        ];
        let mut remote_same = vec![
            make_group("other", t1, "ro", "ao"),
            make_group("host-a", t1, "lc1", "la1"),
            make_group("host-a", t2, "lc2", "la2"),
        ];
        assert!(!detect_cross_repo_config_conflicts(
            &local,
            &remote_same,
            "host-a"
        ));

        // Different canonical ID on host-a at t1 triggers conflict.
        remote_same[1].config = Some(make_cfg_snap("rc1-diff", None, "host-a", t1, 1, 100));
        assert!(detect_cross_repo_config_conflicts(
            &local,
            &remote_same,
            "host-a"
        ));

        // needs_remote_config_repair: false on distinct canonical, false on matching tags, true on same canonical + differing tags.
        let uploads = vec![t1.to_owned()];
        assert!(!needs_remote_config_repair(
            &local,
            &remote_same,
            &uploads,
            "host-a"
        ));
        remote_same[1].config = Some(make_cfg_snap("rc1-copy", Some("lc1"), "host-a", t1, 1, 100));
        assert!(!needs_remote_config_repair(
            &local,
            &remote_same,
            &uploads,
            "host-a"
        ));
        remote_same[1].config = Some(make_cfg_snap("rc1-copy", Some("lc1"), "host-a", t1, 2, 100));
        assert!(needs_remote_config_repair(
            &local,
            &remote_same,
            &uploads,
            "host-a"
        ));
        assert!(!needs_remote_config_repair(
            &local,
            &remote_same,
            &[t2.to_owned()],
            "host-a"
        ));
    }

    #[test]
    fn sync_outcome_completed_and_has_any_snapshot_cover_each_field() {
        let make_outcome = |cf, ef, lv, rv, uploaded: &[&str]| {
            let copy = CopyBatchOutcome {
                failed: cf,
                manifest_error: false,
                uploaded_times: uploaded.iter().map(|s| (*s).to_owned()).collect(),
                forgot_remote: false,
                protected_local: BTreeSet::from(["t1".to_owned()]),
            };
            let expiry = RemoteExpiryOutcome {
                failed: ef,
                verification_error: rv,
                unconfirmed: Vec::new(),
                protect_local: vec!["t2".to_owned()],
            };
            let vl = VerifiedRuns {
                had_verification_error: lv,
                ..VerifiedRuns::default()
            };
            SyncOutcome::completed(copy, expiry, Vec::new(), Vec::new(), vl)
        };
        let cases = [
            (false, false, false, false, false),
            (true, false, false, false, true),
            (false, true, false, false, true),
            (false, false, true, false, true),
            (false, false, false, true, true),
        ];
        for (cf, ef, lv, rv, expect_failed) in cases {
            let out = make_outcome(cf, ef, lv, rv, &[]);
            assert_eq!((out.failed, out.uploaded_any), (expect_failed, false));
        }
        let with_up = make_outcome(false, false, false, false, &["t1"]);
        assert!(with_up.uploaded_any);
        assert_eq!(
            with_up.protected_local.unwrap(),
            BTreeSet::from(["t1".to_owned(), "t2".to_owned()])
        );

        let empty = GroupedRun {
            host: "h".into(),
            time: "20261220T030000Z".into(),
            config: None,
            config_tags: None,
            extra_configs: Vec::new(),
            pending_configs: Vec::new(),
            apps: Vec::new(),
        };
        let mut with_cfg = empty.clone();
        with_cfg.config = Some(make_snap("c", None, "h", &[]));
        let mut with_extra = empty.clone();
        with_extra
            .extra_configs
            .push(make_snap("e", None, "h", &[]));
        let mut with_pending = empty.clone();
        with_pending
            .pending_configs
            .push(make_snap("p", None, "h", &[]));
        let mut with_app = empty.clone();
        with_app.apps.push(make_app_snap(
            "plex",
            "media",
            "a",
            None,
            "h",
            "20261220T030000Z",
        ));
        assert_eq!(
            (
                has_any_snapshot(&empty),
                has_any_snapshot(&with_cfg),
                has_any_snapshot(&with_extra),
                has_any_snapshot(&with_pending),
                has_any_snapshot(&with_app),
            ),
            (false, true, true, true, true)
        );
    }

    #[test]
    fn ensure_remote_config_compatible_and_classify_with_manifest_enforce_rules() {
        let t1 = "20261220T030000Z";
        let local = make_group("host-a", t1, "c1", "a1");
        let l_cfg = local.config.as_ref().unwrap();
        let tags = local.config_tags.as_ref().unwrap();
        let manifest = make_manifest("host-a", t1, &[("plex", "media", "a1")]);

        assert!(ensure_remote_config_compatible(t1, l_cfg, None, RemoteRepair::Refused).is_ok());
        let mut rem = local.clone();
        assert!(
            ensure_remote_config_compatible(t1, l_cfg, Some(&rem), RemoteRepair::Refused).is_ok()
        );
        rem.config = Some(make_cfg_snap("rc1", Some("c1"), "host-a", t1, 2, 100));
        assert!(
            ensure_remote_config_compatible(t1, l_cfg, Some(&rem), RemoteRepair::Refused).is_err()
        );
        assert!(
            ensure_remote_config_compatible(t1, l_cfg, Some(&rem), RemoteRepair::Allowed).is_ok()
        );
        rem.config = Some(make_cfg_snap("rc-other", None, "host-a", t1, 1, 100));
        assert!(
            ensure_remote_config_compatible(t1, l_cfg, Some(&rem), RemoteRepair::Allowed).is_err()
        );
        rem.config = Some(l_cfg.clone());
        rem.extra_configs
            .push(make_snap("extra", None, "host-a", &[]));
        assert!(
            ensure_remote_config_compatible(t1, l_cfg, Some(&rem), RemoteRepair::Allowed).is_err()
        );

        let synced = classify_with_manifest(&local, l_cfg, tags, Some(&local), &manifest);
        let local_only = classify_with_manifest(&local, l_cfg, tags, None, &manifest);
        let extra_rem = classify_with_manifest(&local, l_cfg, tags, Some(&rem), &manifest);
        let mut wrong_host = local.clone();
        wrong_host.host = "other".into();
        let host_rem = classify_with_manifest(&local, l_cfg, tags, Some(&wrong_host), &manifest);
        let mut no_app = local.clone();
        no_app.apps.clear();
        let app_rem = classify_with_manifest(&local, l_cfg, tags, Some(&no_app), &manifest);
        assert_eq!(
            (
                synced.place,
                synced.local_complete,
                local_only.place,
                extra_rem.place,
                host_rem.place,
                app_rem.place,
            ),
            (
                UploadPlace::Synced,
                true,
                UploadPlace::LocalOnly,
                UploadPlace::RemoteIncomplete,
                UploadPlace::RemoteIncomplete,
                UploadPlace::RemoteIncomplete,
            )
        );
    }

    #[test]
    fn check_manifest_apps_and_authorized_apps_enforce_every_variant() {
        let t1 = "20261220T030000Z";
        let mut run = GroupedRun {
            host: "host-a".into(),
            time: t1.into(),
            config: Some(make_cfg_snap("c1", None, "host-a", t1, 2, 200)),
            config_tags: Some(make_cfg_tags(2, 200)),
            extra_configs: Vec::new(),
            pending_configs: Vec::new(),
            apps: vec![
                make_app_snap("plex", "media", "a1-cur", Some("a1-orig"), "host-a", t1),
                make_app_snap("db", "core", "a2-id", Some("a2-other"), "host-a", t1),
            ],
        };
        let mut manifest = make_manifest(
            "host-a",
            t1,
            &[("plex", "media", "a1-orig"), ("db", "core", "a2-id")],
        );
        // Add non-app and failed archives that must be ignored.
        manifest.archives.push(Archive {
            kind: Kind::Config,
            name: "config".into(),
            stack: None,
            mode: "config".into(),
            snapshot_id: None,
            canonical_id: None,
            size: 1,
            bytes_read: 1,
            files: 1,
            warnings: 0,
            rules: Vec::new(),
            skipped: Vec::new(),
            status: Status::Complete,
            error: None,
            failure_stage: None,
        });
        manifest.archives.push(Archive {
            kind: Kind::App,
            name: "broken".into(),
            stack: Some("media".into()),
            mode: "live".into(),
            snapshot_id: None,
            canonical_id: None,
            size: 0,
            bytes_read: 0,
            files: 0,
            warnings: 0,
            rules: Vec::new(),
            skipped: Vec::new(),
            status: Status::Failed,
            error: Some("err".into()),
            failure_stage: None,
        });
        let expected_tags = crate::config_snapshot::expected_summary_tags(&manifest);
        assert!(run_matches_manifest_apps(&run, &manifest, &expected_tags));
        assert_eq!(
            manifest_mismatch_reason(&run, &manifest, &expected_tags),
            None
        );
        let auth = authorized_app_snapshots(&run, &manifest).unwrap();
        let auth_ids: Vec<&str> = auth.iter().map(|a| a.snapshot.id.as_str()).collect();
        assert_eq!(auth_ids, vec!["a1-cur", "a2-id"]);

        // Wrong host, wrong time, summary mismatch, missing app, malformed stack.
        let mut bad_host = manifest.clone();
        bad_host.host = "other".into();
        let mut bad_time = manifest.clone();
        bad_time.time = "20261219T030000Z".into();
        let bad_tags = make_cfg_tags(1, 200);
        let mut no_stack = manifest.clone();
        no_stack.archives[0].stack = None;
        run.apps.pop();
        assert_eq!(
            (
                manifest_mismatch_reason(&run, &bad_host, &expected_tags).as_deref(),
                manifest_mismatch_reason(&run, &bad_time, &expected_tags).as_deref(),
                manifest_mismatch_reason(&run, &manifest, &bad_tags).as_deref(),
                manifest_mismatch_reason(&run, &manifest, &expected_tags).as_deref(),
                manifest_mismatch_reason(&run, &no_stack, &expected_tags).as_deref(),
            ),
            (
                Some("manifest host or timestamp does not match run tags"),
                Some("manifest host or timestamp does not match run tags"),
                Some("config summary tags do not match manifest"),
                Some("missing manifest app `db`"),
                Some("manifest completed apps do not match snapshots"),
            )
        );
        assert!(authorized_app_snapshots(&run, &manifest).is_err());
        assert!(authorized_app_snapshots(&run, &no_stack).is_err());
        assert_authorized_app_field_mismatches(t1);
    }

    fn assert_authorized_app_field_mismatches(t1: &str) {
        let manifest = make_manifest("host-a", t1, &[("plex", "media", "a1")]);
        let wrong_app = GroupedRun {
            apps: vec![make_app_snap("other", "media", "a1", None, "host-a", t1)],
            ..make_group("host-a", t1, "c1", "a1")
        };
        let wrong_stack = GroupedRun {
            apps: vec![make_app_snap("plex", "other", "a1", None, "host-a", t1)],
            ..make_group("host-a", t1, "c1", "a1")
        };
        let wrong_id = GroupedRun {
            apps: vec![make_app_snap("plex", "media", "other", None, "host-a", t1)],
            ..make_group("host-a", t1, "c1", "a1")
        };
        assert_eq!(
            (
                authorized_app_snapshots(&wrong_app, &manifest).is_err(),
                authorized_app_snapshots(&wrong_stack, &manifest).is_err(),
                authorized_app_snapshots(&wrong_id, &manifest).is_err(),
            ),
            (true, true, true)
        );
    }

    #[test]
    fn collect_expiry_ids_and_summary_logging_helpers_cover_hosts_and_counts() {
        const PROBE_ENV: &str = "HOLO_TEST_MAINT_PURE_LOG_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            run_expiry_ids_and_log_assertions();
            return;
        }
        spawn_maint_probe(
            "run::maintenance::tests::collect_expiry_ids_and_summary_logging_helpers_cover_hosts_and_counts",
            PROBE_ENV,
            &[],
        );
    }

    fn run_expiry_ids_and_log_assertions() {
        let t1 = "20261218T030000Z";
        let t2 = "20261219T030000Z";
        let t3 = "20261220T030000Z";
        let mut kept_with_pending = make_group("host-a", t3, "c3", "a3");
        kept_with_pending
            .pending_configs
            .push(make_snap("p3", None, "host-a", &[]));
        let mut unpublished = make_group("host-a", "20261221T030000Z", "c4", "a4");
        unpublished.config = None;
        unpublished
            .pending_configs
            .push(make_snap("p4", None, "host-a", &[]));
        let groups = vec![
            make_group("host-a", t2, "c2", "a2"),
            make_group("host-a", t1, "c1", "a1"),
            make_group("other", t1, "co", "ao"),
            kept_with_pending,
            unpublished,
        ];
        let expired = BTreeSet::from([t1.to_owned(), t2.to_owned()]);
        let (cfg_ids, app_ids, names) = collect_expiry_ids(&groups, &expired, "host-a");
        assert_eq!(cfg_ids, vec!["c2", "c1"]);
        assert_eq!(app_ids, vec!["a2", "a1", "p3"]);
        assert_eq!(names, vec![t1, t2]);

        let mut summary = Summary::for_test(t2);
        record_sync_summary(
            Some(&mut summary),
            &[],
            &[t2.to_owned()],
            &[t1.to_owned(), t2.to_owned()],
        );
        assert_eq!(summary.sync_state_for_test(), ("uploaded", 1));

        let ((), logs) = crate::test_support::capture_logs(|| {
            log_expired_runs(&[t1.to_owned(), t2.to_owned()], true, Some(&mut summary));
            log_expired_runs(&[t1.to_owned(), t2.to_owned()], false, Some(&mut summary));
            note_other_hosts(&[(t1.to_owned(), "other".to_owned())]);
        });
        assert_eq!((summary.removed_remote, summary.removed_local), (2, 2));
        assert!(
            logs.contains("removed run 20261218T030000Z from the remote")
                && logs.contains("removed run 20261218T030000Z\n")
                && logs.contains("keeping run 20261218T030000Z: it belongs to host other"),
            "{logs}"
        );
    }

    struct MaintFixture {
        _exec: tempfile::TempDir,
        _work: tempfile::TempDir,
        state: PathBuf,
        restic: Restic,
        work: PathBuf,
    }

    impl MaintFixture {
        fn new(state_dir: PathBuf) -> Self {
            let exec = crate::test_support::exec_tempdir();
            let work_dir = crate::test_support::clean_tempdir();
            let work = work_dir.path().canonicalize().unwrap();
            let fake = exec.path().join("restic");
            crate::test_support::write_exec_script(&fake, FAKE_MAINT_RESTIC);
            fs::create_dir_all(&state_dir).unwrap();
            let restic = Restic::for_test(fake, "pw-secret", work.join("cache"));
            Self {
                _exec: exec,
                _work: work_dir,
                state: state_dir,
                restic,
                work,
            }
        }

        fn config_with_remote_keep(
            &self,
            keep_local: usize,
            remote: Option<&str>,
            keep_remote: &str,
        ) -> Config {
            let cfg_dir = self.work.join(format!(
                "cfg-{keep_local}-{}-{keep_remote}",
                remote.is_some()
            ));
            fs::create_dir_all(&cfg_dir).unwrap();
            let mut body = format!(
                "hostname = \"host-a\"\n\
                 backup_dir = \"{}\"\n\
                 backup_keep_local = {keep_local}\n\
                 backup_keep_remote = \"{keep_remote}\"\n\
                 timezone = \"UTC\"\n",
                self.work.join("bak").display()
            );
            if let Some(rem) = remote {
                use std::fmt::Write as _;
                let _ = writeln!(body, "backup_remote = \"{rem}\"");
            }
            let path = cfg_dir.join("config.toml");
            fs::write(&path, body).unwrap();
            Config::load_from(path, |_| None).unwrap()
        }

        fn config(&self, keep_local: usize, remote: Option<&str>) -> Config {
            self.config_with_remote_keep(keep_local, remote, "1")
        }
    }

    #[test]
    fn maintain_remote_only_and_local_only_drive_expiry_prune_and_flags() {
        const PROBE_ENV: &str = "HOLO_TEST_MAINT_SINGLE_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let state = PathBuf::from(std::env::var_os("FAKE_MAINT_STATE").unwrap());
            let fx = MaintFixture::new(state);
            run_maintain_remote_only_cases(&fx);
            run_maintain_local_only_cases(&fx);
            return;
        }
        let state_tmp = crate::test_support::clean_tempdir();
        let state_str = state_tmp.path().display().to_string();
        spawn_maint_probe(
            "run::maintenance::tests::maintain_remote_only_and_local_only_drive_expiry_prune_and_flags",
            PROBE_ENV,
            &[
                ("FAKE_MAINT_STATE", &state_str),
                ("HOLO_TEST_NOW", "20261220T030000Z"),
            ],
        );
    }

    fn run_maintain_remote_only_cases(fx: &MaintFixture) {
        let cfg = fx.config(0, Some("r2:bucket"));
        let interrupt = Interrupt::new(&cfg).unwrap();
        let target = repo::remote_repo(&cfg, "host-a").unwrap();
        let run_case = |was_pending, had_rw, summary: Option<&mut Summary>| {
            let params = MaintainParams {
                config: &cfg,
                restic: &fx.restic,
                host: "host-a",
                target: &target,
                was_pending,
                had_failed_or_rewritten: had_rw,
                interrupt: &interrupt,
            };
            maintain(&params, summary).unwrap()
        };

        // 1. Verification error skips expiry; clean single run prunes only when pending/rewritten.
        write_run_to_store(
            &fx.state,
            "remote",
            "host-a",
            "20261219T030000Z",
            "rc1",
            "ra1",
            false,
        );
        let verr = run_case(false, false, None);
        let ops_after_verr = read_ops(&fx.state);
        fs::remove_file(fx.state.join("remote.snaps.ndjson")).unwrap();
        write_run_to_store(
            &fx.state,
            "remote",
            "host-a",
            "20261219T030000Z",
            "rc1",
            "ra1",
            true,
        );
        let clean_noop = run_case(false, false, None);
        let ops_after_noop = read_ops(&fx.state);
        state::mark_prune_pending(&cfg, true).unwrap();
        let clean_pending = run_case(true, false, None);
        let pending_cleared = !state::is_prune_pending(&cfg, true);
        let ops_after_pending = read_ops(&fx.state);
        let before_rw = ops_after_pending.len();
        let clean_rw = run_case(false, true, None);
        let ops_after_rw = read_ops(&fx.state)[before_rw..].to_vec();
        assert_eq!(
            (
                verr,
                ops_after_verr,
                clean_noop,
                ops_after_noop,
                clean_pending,
                pending_cleared,
                ops_after_pending,
                clean_rw,
                ops_after_rw,
            ),
            (
                true,
                Vec::new(),
                false,
                Vec::new(),
                false,
                true,
                vec!["prune|remote".to_owned()],
                false,
                vec!["prune|remote".to_owned()],
            )
        );
        run_maintain_remote_only_expiry_pair(fx, &cfg, &target, &interrupt);
    }

    fn run_maintain_remote_only_expiry_pair(
        fx: &MaintFixture,
        cfg: &Config,
        target: &RepoTarget,
        interrupt: &Interrupt,
    ) {
        let mut summary = Summary::for_test("20261220T030000Z");
        let params = MaintainParams {
            config: cfg,
            restic: &fx.restic,
            host: "host-a",
            target,
            was_pending: false,
            had_failed_or_rewritten: false,
            interrupt,
        };
        write_run_to_store(
            &fx.state,
            "remote",
            "host-a",
            "20261220T030000Z",
            "rc2",
            "ra2",
            true,
        );
        fs::write(fx.state.join("fail_forget_p2_remote"), "").unwrap();
        let failed = maintain(&params, Some(&mut summary)).unwrap();
        let still_pending = state::is_prune_pending(cfg, true);
        let count_after_fail = summary.removed_remote;

        fs::remove_file(fx.state.join("fail_forget_p2_remote")).unwrap();
        fs::remove_file(fx.state.join("remote.snaps.ndjson")).unwrap();
        write_run_to_store(
            &fx.state,
            "remote",
            "host-a",
            "20261219T030000Z",
            "rc1",
            "ra1",
            true,
        );
        write_run_to_store(
            &fx.state,
            "remote",
            "host-a",
            "20261220T030000Z",
            "rc2",
            "ra2",
            true,
        );
        let before2 = read_ops(&fx.state).len();
        let ok = maintain(&params, Some(&mut summary)).unwrap();
        let cleared = !state::is_prune_pending(cfg, true);
        assert_eq!(
            (
                failed,
                still_pending,
                count_after_fail,
                ok,
                cleared,
                summary.removed_remote,
                read_ops(&fx.state)[before2..].to_vec(),
            ),
            (
                true,
                true,
                0,
                false,
                true,
                1,
                vec![
                    "forget|remote|noprune|rc1".to_owned(),
                    "forget|remote|prune|ra1".to_owned(),
                ],
            )
        );
    }

    fn run_maintain_local_only_cases(fx: &MaintFixture) {
        let cfg = fx.config(1, None);
        let interrupt = Interrupt::new(&cfg).unwrap();
        let target = RepoTarget::Local(repo::local_repo_path(&cfg).unwrap());
        let run_case = |was_pending, had_rw| {
            let params = MaintainParams {
                config: &cfg,
                restic: &fx.restic,
                host: "host-a",
                target: &target,
                was_pending,
                had_failed_or_rewritten: had_rw,
                interrupt: &interrupt,
            };
            maintain(&params, None).unwrap()
        };

        write_run_to_store(
            &fx.state,
            "local",
            "host-a",
            "20261219T030000Z",
            "lc1",
            "la1",
            false,
        );
        let verr = run_case(false, false);
        fs::remove_file(fx.state.join("local.snaps.ndjson")).unwrap();
        write_run_to_store(
            &fx.state,
            "local",
            "host-a",
            "20261219T030000Z",
            "lc1",
            "la1",
            true,
        );
        write_run_to_store(
            &fx.state,
            "local",
            "other",
            "20261218T030000Z",
            "oc1",
            "oa1",
            true,
        );
        let before = read_ops(&fx.state).len();
        let (noop, logs) = crate::test_support::capture_logs(|| run_case(false, false));
        let noop_ops = read_ops(&fx.state)[before..].to_vec();
        state::mark_prune_pending(&cfg, false).unwrap();
        let b2 = read_ops(&fx.state).len();
        let pend_ok = run_case(true, false);
        let pend_cleared = !state::is_prune_pending(&cfg, false);
        let pend_ops = read_ops(&fx.state)[b2..].to_vec();
        let b3 = read_ops(&fx.state).len();
        let rw_ok = run_case(false, true);
        let rw_ops = read_ops(&fx.state)[b3..].to_vec();
        assert_eq!(
            (
                verr,
                noop,
                noop_ops,
                logs.contains("belongs to host other"),
                pend_ok,
                pend_cleared,
                pend_ops,
                rw_ok,
                rw_ops,
            ),
            (
                true,
                false,
                Vec::new(),
                true,
                false,
                true,
                vec!["prune|local".to_owned()],
                false,
                vec!["prune|local".to_owned()],
            )
        );
        assert_local_only_expiry_and_fail(fx, &cfg, &target, &interrupt);
    }

    fn assert_local_only_expiry_and_fail(
        fx: &MaintFixture,
        cfg: &Config,
        target: &RepoTarget,
        interrupt: &Interrupt,
    ) {
        let run_case = |was_pending| {
            maintain(
                &MaintainParams {
                    config: cfg,
                    restic: &fx.restic,
                    host: "host-a",
                    target,
                    was_pending,
                    had_failed_or_rewritten: false,
                    interrupt,
                },
                None,
            )
            .unwrap()
        };
        write_run_to_store(
            &fx.state,
            "local",
            "host-a",
            "20261220T030000Z",
            "lc2",
            "la2",
            true,
        );
        let b4 = read_ops(&fx.state).len();
        let exp_ok = run_case(false);
        let exp_ops = read_ops(&fx.state)[b4..].to_vec();
        fs::write(fx.state.join("fail_prune_local"), "").unwrap();
        state::mark_prune_pending(cfg, false).unwrap();
        let fail_prune = run_case(true);
        let kept_pending = state::is_prune_pending(cfg, false);
        fs::remove_file(fx.state.join("fail_prune_local")).unwrap();
        assert_eq!(
            (exp_ok, exp_ops, fail_prune, kept_pending),
            (
                false,
                vec![
                    "forget|local|noprune|lc1".to_owned(),
                    "forget|local|prune|la1".to_owned(),
                ],
                true,
                true,
            )
        );
    }

    #[test]
    fn maintain_local_and_remote_syncs_and_protects_unuploaded_runs() {
        const PROBE_ENV: &str = "HOLO_TEST_MAINT_SYNC_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let state = PathBuf::from(std::env::var_os("FAKE_MAINT_STATE").unwrap());
            let fx = MaintFixture::new(state);
            run_prepare_remote_groups_cases(&fx);
            run_local_and_remote_maintain_cases(&fx);
            return;
        }
        let state_tmp = crate::test_support::clean_tempdir();
        let state_str = state_tmp.path().display().to_string();
        spawn_maint_probe(
            "run::maintenance::tests::maintain_local_and_remote_syncs_and_protects_unuploaded_runs",
            PROBE_ENV,
            &[
                ("FAKE_MAINT_STATE", &state_str),
                ("HOLO_TEST_NOW", "20261220T030000Z"),
            ],
        );
    }

    fn run_prepare_remote_groups_cases(fx: &MaintFixture) {
        let cfg = fx.config(1, Some("r2:bucket"));
        let interrupt = Interrupt::new(&cfg).unwrap();
        let local = RepoTarget::Local(repo::local_repo_path(&cfg).unwrap());
        let remote = repo::remote_repo(&cfg, "host-a").unwrap();
        write_run_to_store(
            &fx.state,
            "remote",
            "host-a",
            "20261219T030000Z",
            "rc1",
            "ra1",
            true,
        );

        fs::write(fx.state.join("fail_init_remote"), "").unwrap();
        assert!(
            prepare_remote_groups(&fx.restic, &cfg, &remote, &local, &interrupt)
                .unwrap()
                .is_none()
        );
        fs::remove_file(fx.state.join("fail_init_remote")).unwrap();

        fs::write(fx.state.join("fail_lock_remote"), "").unwrap();
        assert!(
            prepare_remote_groups(&fx.restic, &cfg, &remote, &local, &interrupt)
                .unwrap()
                .is_none()
        );
        fs::remove_file(fx.state.join("fail_lock_remote")).unwrap();

        fs::write(fx.state.join("fail_snaps_remote"), "").unwrap();
        assert!(
            prepare_remote_groups(&fx.restic, &cfg, &remote, &local, &interrupt)
                .unwrap()
                .is_none()
        );
        fs::remove_file(fx.state.join("fail_snaps_remote")).unwrap();

        let groups = prepare_remote_groups(&fx.restic, &cfg, &remote, &local, &interrupt)
            .unwrap()
            .unwrap();
        assert_eq!(groups.len(), 1);
        fs::remove_file(fx.state.join("remote.snaps.ndjson")).unwrap();
    }

    fn run_local_and_remote_maintain_cases(fx: &MaintFixture) {
        let cfg = fx.config_with_remote_keep(1, Some("r2:bucket"), "3");
        let interrupt = Interrupt::new(&cfg).unwrap();
        let local = RepoTarget::Local(repo::local_repo_path(&cfg).unwrap());
        let call = |was_pending, had_rw| {
            let params = MaintainParams {
                config: &cfg,
                restic: &fx.restic,
                host: "host-a",
                target: &local,
                was_pending,
                had_failed_or_rewritten: had_rw,
                interrupt: &interrupt,
            };
            maintain(&params, None).unwrap()
        };

        write_run_to_store(
            &fx.state,
            "local",
            "host-a",
            "20261218T030000Z",
            "lc1",
            "la1",
            true,
        );
        write_run_to_store(
            &fx.state,
            "local",
            "host-a",
            "20261219T030000Z",
            "lc2",
            "la2",
            true,
        );
        fs::write(fx.state.join("fail_snaps_remote"), "").unwrap();
        let rem_down = call(false, false);
        fs::remove_file(fx.state.join("fail_snaps_remote")).unwrap();

        fs::write(fx.state.join("fail_copy"), "").unwrap();
        let (failed1, logs1) = crate::test_support::capture_logs(|| call(false, false));
        write_run_to_store(
            &fx.state,
            "local",
            "host-a",
            "20261220T030000Z",
            "lc3",
            "la3",
            true,
        );
        let (failed2, logs2) = crate::test_support::capture_logs(|| call(false, false));
        fs::remove_file(fx.state.join("fail_copy")).unwrap();
        assert_eq!(
            (
                rem_down,
                failed1,
                logs1.contains("keeping 1 finished local run not yet on the remote"),
                failed2,
                logs2.contains("keeping 2 finished local runs not yet on the remote"),
            ),
            (true, true, true, true, true)
        );
        run_local_and_remote_sync_and_failures(fx, &cfg, &local, &interrupt);
    }

    fn run_local_and_remote_sync_and_failures(
        fx: &MaintFixture,
        cfg: &Config,
        local: &RepoTarget,
        interrupt: &Interrupt,
    ) {
        let call = |was_pending, had_rw| {
            let params = MaintainParams {
                config: cfg,
                restic: &fx.restic,
                host: "host-a",
                target: local,
                was_pending,
                had_failed_or_rewritten: had_rw,
                interrupt,
            };
            maintain(&params, None).unwrap()
        };
        state::mark_prune_pending(cfg, false).unwrap();
        let b_sync = read_ops(&fx.state).len();
        let (failed3, logs3) = crate::test_support::capture_logs(|| call(true, false));
        let sync_ops = read_ops(&fx.state)[b_sync..].to_vec();
        let cleared_local = !state::is_prune_pending(cfg, false);

        // No-op clean run: no pending, no expiry, no rewrite -> zero local prune!
        let b_noop = read_ops(&fx.state).len();
        let noop_ok = call(false, false);
        let noop_ops = read_ops(&fx.state)[b_noop..].to_vec();

        // Pending-only without local expiry triggers local prune.
        let b_pend = read_ops(&fx.state).len();
        let pend_ok = call(true, false);
        let pend_ops = read_ops(&fx.state)[b_pend..].to_vec();

        fs::write(fx.state.join("fail_prune_local"), "").unwrap();
        state::mark_prune_pending(cfg, false).unwrap();
        let local_fail = call(false, true);
        let kept_pending = state::is_prune_pending(cfg, false);
        fs::remove_file(fx.state.join("fail_prune_local")).unwrap();
        assert_eq!(
            [
                failed3,
                cleared_local,
                !logs3.contains("not yet on the remote"),
                sync_ops.iter().any(|l| l == "copy|remote|la3"),
                sync_ops.iter().any(|l| l == "copy|remote|lc3"),
                sync_ops
                    .iter()
                    .any(|l| l.starts_with("forget|local|noprune|")),
                noop_ok,
                noop_ops.iter().any(|l| l == "prune|local"),
                pend_ok,
                pend_ops.iter().any(|l| l == "prune|local"),
                local_fail,
                kept_pending,
            ],
            [
                false, true, true, true, true, true, false, false, false, true, true, true
            ]
        );
        assert_local_and_remote_verify_errors(fx, cfg, local, interrupt);
    }

    fn assert_local_and_remote_verify_errors(
        fx: &MaintFixture,
        cfg: &Config,
        local: &RepoTarget,
        interrupt: &Interrupt,
    ) {
        write_run_to_store(
            &fx.state,
            "local",
            "host-a",
            "20261221T030000Z",
            "lc4",
            "la4",
            true,
        );
        write_run_to_store(
            &fx.state,
            "remote",
            "host-a",
            "20261217T030000Z",
            "rc-bad",
            "ra-bad",
            false,
        );
        let before_remote_err = read_ops(&fx.state).len();
        let rem_verr = maintain(
            &MaintainParams {
                config: cfg,
                restic: &fx.restic,
                host: "host-a",
                target: local,
                was_pending: false,
                had_failed_or_rewritten: false,
                interrupt,
            },
            None,
        )
        .unwrap();
        let rverr_ops = read_ops(&fx.state)[before_remote_err..].to_vec();

        let cfg_r1 = fx.config_with_remote_keep(1, Some("r2:bucket"), "1");
        fs::remove_file(fx.state.join("remote.snaps.ndjson")).unwrap();
        fs::remove_file(fx.state.join("local.snaps.ndjson")).unwrap();
        for (scope, t, cid, aid, ok) in [
            ("remote", "20261218T030000Z", "rc1", "ra1", true),
            ("remote", "20261219T030000Z", "rc2", "ra2", true),
            ("local", "20261218T030000Z", "lc1", "la1", true),
            ("local", "20261219T030000Z", "lc2", "la2", true),
            ("local", "20261220T030000Z", "lc-bad", "la-bad", false),
        ] {
            write_run_to_store(&fx.state, scope, "host-a", t, cid, aid, ok);
        }
        let before_local_err = read_ops(&fx.state).len();
        let loc_verr = maintain(
            &MaintainParams {
                config: &cfg_r1,
                restic: &fx.restic,
                host: "host-a",
                target: local,
                was_pending: false,
                had_failed_or_rewritten: false,
                interrupt,
            },
            None,
        )
        .unwrap();
        let lverr_ops = read_ops(&fx.state)[before_local_err..].to_vec();
        assert_eq!(
            (
                rem_verr,
                rverr_ops.iter().any(|l| l.starts_with("forget|local|")),
                loc_verr,
                lverr_ops.iter().any(|l| l.starts_with("forget|")),
            ),
            (true, false, true, false)
        );
    }

    #[test]
    fn copy_one_run_repair_pending_and_finalize_expiry_cover_all_branches() {
        const PROBE_ENV: &str = "HOLO_TEST_MAINT_COPY_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let state = PathBuf::from(std::env::var_os("FAKE_MAINT_STATE").unwrap());
            let fx = MaintFixture::new(state);
            run_resolve_repair_and_copy_cases(&fx);
            run_finalize_remote_expiry_cases(&fx);
            return;
        }
        let state_tmp = crate::test_support::clean_tempdir();
        let state_str = state_tmp.path().display().to_string();
        spawn_maint_probe(
            "run::maintenance::tests::copy_one_run_repair_pending_and_finalize_expiry_cover_all_branches",
            PROBE_ENV,
            &[
                ("FAKE_MAINT_STATE", &state_str),
                ("HOLO_TEST_NOW", "20261220T030000Z"),
            ],
        );
    }

    fn run_resolve_repair_and_copy_cases(fx: &MaintFixture) {
        let cfg = fx.config(1, Some("r2:bucket"));
        let interrupt = Interrupt::new(&cfg).unwrap();
        let t1 = "20261219T030000Z";
        let t2 = "20261220T030000Z";
        let local_g = vec![
            make_group("other", t1, "lo", "ao"),
            make_group("host-a", t1, "lc1", "la1"),
            make_group("host-a", t2, "lc2", "la2"),
        ];
        let mut rem_g = vec![
            make_group("other", t1, "ro", "ao"),
            make_group("host-a", t1, "rc1-old", "la1"),
        ];
        rem_g[1].config = Some(make_cfg_snap("rc1-old", Some("lc1"), "host-a", t1, 2, 100));

        assert_resolve_remote_repair_cases(fx, &cfg, &local_g, &rem_g, t1, t2, &interrupt);
        assert_copy_pending_runs_cases(fx, &cfg, &local_g, &rem_g, t1, t2, &interrupt);
    }

    fn assert_resolve_remote_repair_cases(
        fx: &MaintFixture,
        cfg: &Config,
        local_g: &[GroupedRun],
        rem_g: &[GroupedRun],
        t1: &str,
        t2: &str,
        interrupt: &Interrupt,
    ) {
        let make_plan = |conf_err, uploads: Vec<String>| PlannedRemoteSync {
            confirmed_remote: ConfirmedRemote {
                runs: Vec::new(),
                manifests_by_id: BTreeMap::new(),
                had_verification_error: conf_err,
            },
            damaged_local: Vec::new(),
            sync_plan: retention::RemoteSyncPlan {
                uploads,
                protected_local: BTreeSet::new(),
            },
        };
        let vl_ok = VerifiedRuns::default();
        let vl_err = VerifiedRuns {
            had_verification_error: true,
            ..VerifiedRuns::default()
        };
        // Use upload=t2 (repair not needed) so the 3 initial verify-error flags are tested cleanly without pre_remote masking them.
        let matrix = [
            (true, &vl_ok, false, t2, RemoteRepair::Refused, true),
            (false, &vl_err, false, t2, RemoteRepair::Refused, true),
            (false, &vl_ok, true, t2, RemoteRepair::Refused, true),
            (false, &vl_ok, false, t1, RemoteRepair::Refused, true),
            (false, &vl_ok, false, t2, RemoteRepair::Allowed, false),
        ];
        for (ce, vl, conflict, upload, expect_rep, expect_verr) in matrix {
            let (rep, verr, _) = resolve_remote_repair(
                &fx.restic,
                cfg,
                "rclone:r2:bucket/host-a/repo",
                local_g,
                rem_g,
                &make_plan(ce, vec![upload.to_owned()]),
                vl,
                conflict,
                "host-a",
                interrupt,
            )
            .unwrap();
            assert_eq!((rep == expect_rep, verr), (true, expect_verr));
        }
    }

    fn seed_copy_pending_store(
        fx: &MaintFixture,
        t1: &str,
        t2: &str,
    ) -> BTreeMap<String, Manifest> {
        write_run_to_store(&fx.state, "local", "host-a", t1, "lc1", "la1", true);
        write_run_to_store(&fx.state, "local", "host-a", t2, "lc2", "la2", true);
        let bad_cfg_tags = make_cfg_snap("rc1-old", Some("lc1"), "host-a", t1, 2, 100).tags;
        let app_tags = repo::build_app_tags(t1, "plex", "media", "live");
        let decoy_cfg_tags = make_cfg_snap("decoy-c", None, "a-other", t1, 1, 100).tags;
        let decoy_new_tags =
            make_cfg_snap("decoy-new", None, "host-a", "20261225T030000Z", 1, 100).tags;
        fs::write(
            fx.state.join("remote.snaps.ndjson"),
            format!(
                "{}{}{}{}",
                snap_ndjson_line("decoy-c", None, "a-other", &decoy_cfg_tags),
                snap_ndjson_line("decoy-new", None, "host-a", &decoy_new_tags),
                snap_ndjson_line("la1", None, "host-a", &app_tags),
                snap_ndjson_line("rc1-old", Some("lc1"), "host-a", &bad_cfg_tags),
            ),
        )
        .unwrap();
        BTreeMap::from([
            (
                t1.to_owned(),
                make_manifest("host-a", t1, &[("plex", "media", "la1")]),
            ),
            (
                t2.to_owned(),
                make_manifest("host-a", t2, &[("plex", "media", "la2")]),
            ),
        ])
    }

    fn assert_copy_pending_runs_cases(
        fx: &MaintFixture,
        cfg: &Config,
        local_g: &[GroupedRun],
        rem_g: &[GroupedRun],
        t1: &str,
        t2: &str,
        interrupt: &Interrupt,
    ) {
        let manifests = seed_copy_pending_store(fx, t1, t2);
        let mut rem_mut = rem_g.to_vec();
        let b_ops = read_ops(&fx.state).len();
        let batch = copy_pending_runs(
            &fx.restic,
            cfg,
            "host-a",
            "/local",
            "rclone:r2:bucket/host-a/repo",
            local_g,
            &mut rem_mut,
            &manifests,
            &retention::RemoteSyncPlan {
                uploads: vec![t1.to_owned(), t2.to_owned()],
                protected_local: BTreeSet::from([t1.to_owned(), t2.to_owned()]),
            },
            RemoteRepair::Allowed,
            interrupt,
        )
        .unwrap();
        let ops = &read_ops(&fx.state)[b_ops..];
        let missing = copy_pending_runs(
            &fx.restic,
            cfg,
            "host-a",
            "/local",
            "rclone:r2:bucket/host-a/repo",
            local_g,
            &mut rem_mut,
            &BTreeMap::new(),
            &retention::RemoteSyncPlan {
                uploads: vec![t1.to_owned()],
                protected_local: BTreeSet::from([t1.to_owned()]),
            },
            RemoteRepair::Allowed,
            interrupt,
        )
        .unwrap();
        assert_eq!(
            (
                batch.failed,
                batch.manifest_error,
                batch.forgot_remote,
                batch.uploaded_times,
                batch.protected_local.is_empty(),
                ops.iter().any(|l| l == "forget|remote|noprune|rc1-old"),
                !ops.iter().any(|l| l == "copy|remote|la1"),
                ops.iter().any(|l| l == "copy|remote|lc1"),
                ops.iter().any(|l| l == "copy|remote|la2"),
                ops.iter().any(|l| l == "copy|remote|lc2"),
                missing.failed,
                missing.manifest_error,
            ),
            (
                false,
                false,
                true,
                vec![t1.to_owned(), t2.to_owned()],
                true,
                true,
                true,
                true,
                true,
                true,
                true,
                true,
            )
        );
        assert_copy_one_run_rejects_extra_config(
            fx,
            cfg,
            &local_g[2],
            &manifests[t2],
            t2,
            interrupt,
        );
    }

    fn assert_copy_one_run_rejects_extra_config(
        fx: &MaintFixture,
        cfg: &Config,
        local_run: &GroupedRun,
        manifest: &Manifest,
        t2: &str,
        interrupt: &Interrupt,
    ) {
        let extra_cfg = make_cfg_snap("rc2-dup", None, "host-a", t2, 1, 100).tags;
        fs::write(
            fx.state.join("extra_cfg_on_copy"),
            snap_ndjson_line("rc2-dup", None, "host-a", &extra_cfg),
        )
        .unwrap();
        fs::write(fx.state.join("remote.snaps.ndjson"), "").unwrap();
        let dup_err = copy_one_run(
            &fx.restic,
            cfg,
            "/local",
            "rclone:r2:bucket/host-a/repo",
            local_run,
            None,
            manifest,
            RemoteRepair::Allowed,
            interrupt,
        )
        .unwrap_err()
        .to_string();
        fs::remove_file(fx.state.join("extra_cfg_on_copy")).unwrap();
        // Reject when a copied app snapshot is not confirmed on remote before config copy.
        fs::write(fx.state.join("skip_copy_mutate"), "").unwrap();
        fs::write(fx.state.join("remote.snaps.ndjson"), "").unwrap();
        let before_unconfirmed = read_ops(&fx.state).len();
        let unconfirmed_err = copy_one_run(
            &fx.restic,
            cfg,
            "/local",
            "rclone:r2:bucket/host-a/repo",
            local_run,
            None,
            manifest,
            RemoteRepair::Allowed,
            interrupt,
        )
        .unwrap_err()
        .to_string();
        let unconfirmed_ops = read_ops(&fx.state)[before_unconfirmed..].to_vec();
        fs::remove_file(fx.state.join("skip_copy_mutate")).unwrap();
        assert_eq!(
            (
                dup_err.contains("was not confirmed complete"),
                unconfirmed_err.contains("copied app snapshot plex was not confirmed on remote"),
                unconfirmed_ops,
            ),
            (true, true, vec!["copy|remote|la2".to_owned()])
        );
    }

    fn run_finalize_remote_expiry_cases(fx: &MaintFixture) {
        let cfg = fx.config(1, Some("r2:bucket"));
        let interrupt = Interrupt::new(&cfg).unwrap();
        let policy = RemotePolicy::from_config(&cfg).unwrap();
        let tz = retention::load_timezone(cfg.get(Key::Timezone)).unwrap();
        let (t1, t2, t3) = ("20261218T030000Z", "20261219T030000Z", "20261220T030000Z");

        let mut inc_other = make_group("other", "20261217T030000Z", "oc1", "oa1");
        inc_other.apps.clear();
        let mut inc_host = make_group("host-a", t1, "rc1", "ra1");
        inc_host.apps.clear();
        let ok_host = make_group("host-a", t2, "rc2", "ra2");
        let mut inc_new = make_group("host-a", t3, "rc3", "ra3");
        inc_new.apps.clear();
        let cached = BTreeMap::from([
            (
                "rc1".to_owned(),
                make_manifest("host-a", t1, &[("plex", "media", "ra1")]),
            ),
            (
                "rc2".to_owned(),
                make_manifest("host-a", t2, &[("plex", "media", "ra2")]),
            ),
            (
                "rc3".to_owned(),
                make_manifest("host-a", t3, &[("plex", "media", "ra3")]),
            ),
        ]);
        let make_copy = |failed, forgot| CopyBatchOutcome {
            failed,
            manifest_error: false,
            uploaded_times: Vec::new(),
            forgot_remote: forgot,
            protected_local: BTreeSet::new(),
        };

        let r_err = finalize_remote_expiry(
            &fx.restic,
            &cfg,
            "host-a",
            "rclone:r2:bucket/host-a/repo",
            &[inc_other.clone(), inc_host.clone(), ok_host.clone()],
            &cached,
            policy,
            &tz,
            false,
            &make_copy(false, false),
            true,
            &interrupt,
            None,
        )
        .unwrap();
        state::mark_prune_pending(&cfg, true).unwrap();
        let b1 = read_ops(&fx.state).len();
        let r_clean = finalize_remote_expiry(
            &fx.restic,
            &cfg,
            "host-a",
            "rclone:r2:bucket/host-a/repo",
            &[inc_other, inc_host.clone(), ok_host.clone(), inc_new],
            &cached,
            policy,
            &tz,
            false,
            &make_copy(false, true),
            false,
            &interrupt,
            None,
        )
        .unwrap();
        let cleared_clean = !state::is_prune_pending(&cfg, true);
        let ops_clean = read_ops(&fx.state)[b1..].to_vec();
        assert_eq!(
            (
                r_err.failed,
                r_err.verification_error,
                r_err.protect_local,
                r_clean.failed,
                r_clean.unconfirmed,
                cleared_clean,
                ops_clean,
            ),
            (
                true,
                true,
                vec![t1.to_owned()],
                false,
                vec![t3.to_owned()],
                true,
                vec![
                    "forget|remote|noprune|rc1".to_owned(),
                    "prune|remote".to_owned()
                ],
            )
        );
        assert_finalize_remote_failure_cases(
            fx, &cfg, &cached, policy, &tz, &inc_host, &ok_host, &interrupt,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn assert_finalize_remote_failure_cases(
        fx: &MaintFixture,
        cfg: &Config,
        cached: &BTreeMap<String, Manifest>,
        policy: RemotePolicy,
        tz: &jiff::tz::TimeZone,
        inc_host: &GroupedRun,
        ok_host: &GroupedRun,
        interrupt: &Interrupt,
    ) {
        let run_fin = |groups: &[GroupedRun], pending: bool, copy_failed: bool| {
            let copy = CopyBatchOutcome {
                failed: copy_failed,
                manifest_error: false,
                uploaded_times: Vec::new(),
                forgot_remote: false,
                protected_local: BTreeSet::new(),
            };
            finalize_remote_expiry(
                &fx.restic,
                cfg,
                "host-a",
                "rclone:r2:bucket/host-a/repo",
                groups,
                cached,
                policy,
                tz,
                pending,
                &copy,
                false,
                interrupt,
                None,
            )
            .unwrap()
        };
        state::mark_prune_pending(cfg, true).unwrap();
        let b2 = read_ops(&fx.state).len();
        let r_cfail = run_fin(std::slice::from_ref(ok_host), false, true);
        let kept_pending = state::is_prune_pending(cfg, true);
        let ops_cfail = read_ops(&fx.state)[b2..].to_vec();

        let b_noop = read_ops(&fx.state).len();
        let r_noop = run_fin(std::slice::from_ref(ok_host), false, false);
        let ops_noop = read_ops(&fx.state)[b_noop..].to_vec();

        let b_pend = read_ops(&fx.state).len();
        let r_pend = run_fin(std::slice::from_ref(ok_host), true, false);
        let ops_pend = read_ops(&fx.state)[b_pend..].to_vec();

        let ok_t3 = make_group("host-a", "20261220T030000Z", "rc3", "ra3");
        fs::write(fx.state.join("fail_forget_p1_remote"), "").unwrap();
        let r_exp_fail = run_fin(&[inc_host.clone(), ok_host.clone(), ok_t3], false, false);
        fs::remove_file(fx.state.join("fail_forget_p1_remote")).unwrap();
        assert_eq!(
            (
                r_cfail.failed,
                kept_pending,
                ops_cfail,
                r_noop.failed,
                ops_noop,
                r_pend.failed,
                ops_pend,
                r_exp_fail.failed,
                r_exp_fail.unconfirmed,
            ),
            (
                false,
                true,
                vec!["prune|remote".to_owned()],
                false,
                Vec::new(),
                false,
                vec!["prune|remote".to_owned()],
                true,
                vec!["20261218T030000Z".to_owned()],
            )
        );
    }

    #[test]
    fn inspect_verify_warn_and_two_phase_expiry_cover_remaining_paths() {
        const PROBE_ENV: &str = "HOLO_TEST_MAINT_INSPECT_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let state = PathBuf::from(std::env::var_os("FAKE_MAINT_STATE").unwrap());
            let fx = MaintFixture::new(state);
            run_inspect_and_verify_cases(&fx);
            run_warn_and_expiry_cases(&fx);
            return;
        }
        let state_tmp = crate::test_support::clean_tempdir();
        let state_str = state_tmp.path().display().to_string();
        spawn_maint_probe(
            "run::maintenance::tests::inspect_verify_warn_and_two_phase_expiry_cover_remaining_paths",
            PROBE_ENV,
            &[
                ("FAKE_MAINT_STATE", &state_str),
                ("HOLO_TEST_NOW", "20261220T030000Z"),
            ],
        );
    }

    fn run_inspect_and_verify_cases(fx: &MaintFixture) {
        let cfg = fx.config(1, Some("r2:bucket"));
        let interrupt = Interrupt::new(&cfg).unwrap();
        let t1 = "20261219T030000Z";
        let t2 = "20261220T030000Z";
        let g1 = make_group("host-a", t1, "c1", "a1");
        let g2 = make_group("host-a", t2, "c2", "a2");
        write_run_to_store(&fx.state, "local", "host-a", t1, "c1", "a1", true);

        // inspect_upload_status: synced, local-extra-configs, missing config_tags, missing manifest, no-local-config -> remote-only / local-only.
        let ok = inspect_upload_status(
            &fx.restic,
            &cfg,
            "/l",
            Some("rclone:r"),
            &g1,
            Some(&g1),
            Some(&interrupt),
        )
        .unwrap();
        let mut extra = g1.clone();
        extra
            .extra_configs
            .push(make_snap("ex", None, "host-a", &[]));
        let extra_res = inspect_upload_status(
            &fx.restic,
            &cfg,
            "/l",
            Some("rclone:r"),
            &extra,
            Some(&g1),
            Some(&interrupt),
        )
        .unwrap();
        let mut no_tags = g1.clone();
        no_tags.config_tags = None;
        let no_tags_res = inspect_upload_status(
            &fx.restic,
            &cfg,
            "/l",
            Some("rclone:r"),
            &no_tags,
            None,
            Some(&interrupt),
        )
        .unwrap();
        let bad_dump = inspect_upload_status(
            &fx.restic,
            &cfg,
            "/l",
            Some("rclone:r"),
            &g2,
            Some(&g2),
            Some(&interrupt),
        )
        .unwrap();
        let mut no_cfg = g1.clone();
        no_cfg.config = None;
        let no_cfg_local = inspect_upload_status(
            &fx.restic,
            &cfg,
            "/l",
            Some("rclone:r"),
            &no_cfg,
            None,
            Some(&interrupt),
        )
        .unwrap();
        let no_cfg_rem = inspect_upload_status(
            &fx.restic,
            &cfg,
            "/l",
            Some("rclone:r"),
            &no_cfg,
            Some(&g1),
            Some(&interrupt),
        )
        .unwrap();
        assert_eq!(
            (
                (ok.place, ok.local_complete, ok.had_error),
                (extra_res.place, extra_res.had_error),
                (no_tags_res.place, no_tags_res.had_error),
                (bad_dump.place, bad_dump.had_error),
                no_cfg_local.place,
                no_cfg_rem.place,
            ),
            (
                (UploadPlace::Synced, true, false),
                (UploadPlace::RemoteIncomplete, true),
                (UploadPlace::LocalOnly, false),
                (UploadPlace::RemoteIncomplete, true),
                UploadPlace::LocalOnly,
                UploadPlace::Synced,
            )
        );
        assert_remote_only_verify_and_confirmed_cases(
            fx, &cfg, &g1, &g2, &extra, &no_tags, &no_cfg, t1,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn assert_remote_only_verify_and_confirmed_cases(
        fx: &MaintFixture,
        cfg: &Config,
        g1: &GroupedRun,
        g2: &GroupedRun,
        extra: &GroupedRun,
        no_tags: &GroupedRun,
        no_cfg: &GroupedRun,
        t1: &str,
    ) {
        let mut rem_inc = g1.clone();
        rem_inc.apps.clear();
        let check_rem = |rem_arg, run| {
            inspect_remote_only_completeness(&fx.restic, cfg, rem_arg, run, None).unwrap()
        };
        assert_eq!(
            (
                check_rem(Some("rclone:r"), g1),
                check_rem(None, g1),
                check_rem(Some("rclone:r"), extra),
                check_rem(Some("rclone:r"), &rem_inc),
                check_rem(Some("rclone:r"), no_tags),
                check_rem(Some("rclone:r"), no_cfg),
            ),
            (
                UploadPlace::Synced,
                UploadPlace::RemoteIncomplete,
                UploadPlace::RemoteIncomplete,
                UploadPlace::RemoteIncomplete,
                UploadPlace::RemoteIncomplete,
                UploadPlace::RemoteIncomplete,
            )
        );

        let other = make_group("other", t1, "oc", "oa");
        let (ver, vlogs) = crate::test_support::capture_logs(|| {
            verify_repo_runs(
                &fx.restic,
                cfg,
                "rclone:r",
                &[other, extra.clone(), no_tags.clone(), g1.clone()],
                "host-a",
                None,
            )
            .unwrap()
        });
        let mut inc_nomani = g2.clone();
        inc_nomani.apps.clear();
        let inc_status =
            inspect_remote_only_with_status(&fx.restic, cfg, Some("rclone:r"), &inc_nomani, None)
                .unwrap();
        let g3 = make_group("host-a", "20261221T030000Z", "c3-memonly", "a3");
        let cached_local = BTreeMap::from([(
            "20261221T030000Z".to_owned(),
            make_manifest("host-a", "20261221T030000Z", &[("plex", "media", "a3")]),
        )]);
        let conf = confirmed_remote_runs(
            &fx.restic,
            cfg,
            "/l",
            "rclone:r",
            &[g1.clone(), g3.clone()],
            &[
                make_group("other", t1, "oc", "oa"),
                rem_inc,
                g1.clone(),
                g2.clone(),
                g3,
            ],
            &cached_local,
            "host-a",
            None,
        )
        .unwrap();
        let conf_pairs: Vec<(&str, &str)> = conf
            .runs
            .iter()
            .map(|r| (r.host.as_str(), r.time.as_str()))
            .collect();
        assert_eq!(
            (
                ver.runs.len(),
                ver.had_verification_error,
                ver.mismatches.len(),
                vlogs.contains("--remote"),
                inc_status.place,
                inc_status.had_error,
                conf_pairs,
                conf.had_verification_error,
            ),
            (
                4,
                true,
                1,
                true,
                UploadPlace::RemoteIncomplete,
                false,
                vec![("host-a", t1), ("host-a", "20261221T030000Z")],
                true,
            )
        );
    }

    fn capture_masked_logs<T>(operation: impl FnOnce() -> T) -> (T, String) {
        use std::fmt::{self, Write as _};
        use std::sync::{Arc, Mutex};
        use tracing::field::{Field, Visit};
        use tracing::span::{Attributes, Id, Record};
        use tracing::{Event, Metadata, Subscriber};

        struct Msg(String);
        impl Visit for Msg {
            fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
                if field.name() == "message" {
                    let _ = write!(self.0, "{value:?}");
                }
            }
            fn record_str(&mut self, field: &Field, value: &str) {
                if field.name() == "message" {
                    self.0.push_str(value);
                }
            }
        }
        struct Collect(Arc<Mutex<Vec<String>>>);
        impl Subscriber for Collect {
            fn enabled(&self, _: &Metadata<'_>) -> bool {
                true
            }
            fn new_span(&self, _: &Attributes<'_>) -> Id {
                Id::from_u64(1)
            }
            fn record(&self, _: &Id, _: &Record<'_>) {}
            fn record_follows_from(&self, _: &Id, _: &Id) {}
            fn event(&self, event: &Event<'_>) {
                let mut msg = Msg(String::new());
                event.record(&mut msg);
                self.0.lock().unwrap().push(holo_log::mask_text(&msg.0));
            }
            fn enter(&self, _: &Id) {}
            fn exit(&self, _: &Id) {}
        }
        let entries = Arc::new(Mutex::new(Vec::new()));
        let value = tracing::subscriber::with_default(Collect(Arc::clone(&entries)), operation);
        let text = entries.lock().unwrap().join("\n");
        (value, text)
    }

    fn run_warn_and_expiry_cases(fx: &MaintFixture) {
        let cfg = fx.config(1, None);
        let interrupt = Interrupt::new(&cfg).unwrap();
        let t1 = "20261219T030000Z";
        let t2 = "20261220T030000Z";
        let g1 = make_group("host-a", t1, "c1", "a1");
        let mut g_nocfg = make_group("host-a", t2, "c2", "a2");
        g_nocfg.config = None;
        let envs = fx.state.join("envs");
        fs::create_dir_all(&envs).unwrap();
        fs::write(
            envs.join("c1.toml"),
            "ARCH_SECRET = \"secret-archived-99\"\n",
        )
        .unwrap();

        let (damaged, wlogs) = capture_masked_logs(|| {
            let confirmed = BTreeSet::from(["20261218T030000Z"]);
            let mismatches = vec![
                ("20261218T030000Z".to_owned(), "already synced".to_owned()),
                (t1.to_owned(), "leaked secret-archived-99".to_owned()),
                (t2.to_owned(), "plain detail".to_owned()),
            ];
            let d = warn_damaged_unconfirmed_locals(
                &fx.restic,
                &cfg,
                "/l",
                &[make_group("other", t1, "oc", "oa"), g1.clone(), g_nocfg],
                &mismatches,
                &confirmed,
                "host-a",
                &interrupt,
            )
            .unwrap();
            let g_noenv = make_group("host-a", "20261221T030000Z", "c-missing", "a-m");
            warn_with_archived_mask(&fx.restic, &cfg, "/l", &g_noenv, "pfx", "raw", None).unwrap();
            d
        });
        assert_eq!(
            (
                damaged,
                wlogs.contains("leaked ********"),
                !wlogs.contains("secret-archived-99"),
                wlogs.contains("plain detail"),
                wlogs.contains("archived environment could not be read"),
            ),
            (vec![t1.to_owned(), t2.to_owned()], true, true, true, true)
        );
        assert_two_phase_expiry_variants(fx, &cfg, &g1, t1, t2, &interrupt);
    }

    fn assert_two_phase_expiry_variants(
        fx: &MaintFixture,
        cfg: &Config,
        g1: &GroupedRun,
        t1: &str,
        t2: &str,
        interrupt: &Interrupt,
    ) {
        let mut cfg_only = make_group("host-a", t1, "co1", "ao1");
        cfg_only.apps.clear();
        let mut app_only = make_group("host-a", t2, "co2", "ao2");
        app_only.config = None;

        let b1 = read_ops(&fx.state).len();
        let f1 = apply_expiry_and_prune(
            &fx.restic,
            cfg,
            "/l",
            &[cfg_only],
            &BTreeSet::from([t1.to_owned()]),
            "host-a",
            false,
            false,
            interrupt,
            None,
        )
        .unwrap();
        let ops1 = read_ops(&fx.state)[b1..].to_vec();

        let b2 = read_ops(&fx.state).len();
        let f2 = apply_expiry_and_prune(
            &fx.restic,
            cfg,
            "/l",
            &[app_only],
            &BTreeSet::from([t2.to_owned()]),
            "host-a",
            false,
            false,
            interrupt,
            None,
        )
        .unwrap();
        let ops2 = read_ops(&fx.state)[b2..].to_vec();

        let b3 = read_ops(&fx.state).len();
        let target = RepoTarget::Local(repo::local_repo_path(cfg).unwrap());
        let (rm_fail, rm_logs) = crate::test_support::capture_logs(|| {
            remove_run_and_prune(&RemoveRun {
                restic: &fx.restic,
                config: cfg,
                target: &target,
                groups: std::slice::from_ref(g1),
                run: t1,
                host: "host-a",
                interrupt,
            })
            .unwrap()
        });
        let ops3 = read_ops(&fx.state)[b3..].to_vec();
        assert_eq!(
            (
                f1,
                ops1,
                f2,
                ops2,
                rm_fail,
                !rm_logs.contains("removed run"),
                ops3
            ),
            (
                false,
                vec![
                    "forget|local|noprune|co1".to_owned(),
                    "prune|local".to_owned()
                ],
                false,
                vec!["forget|local|prune|ao2".to_owned()],
                false,
                true,
                vec![
                    "forget|local|noprune|c1".to_owned(),
                    "forget|local|prune|a1".to_owned(),
                ],
            )
        );
    }
}

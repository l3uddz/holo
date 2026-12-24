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
    let mut verified = VerifiedRuns {
        runs: Vec::with_capacity(groups.len()),
        ..VerifiedRuns::default()
    };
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
        if !remote_run.is_published() || remote_run.state() == repo::RunState::Incomplete {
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

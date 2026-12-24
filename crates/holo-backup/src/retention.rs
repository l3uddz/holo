use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context as _, Result, ensure};
use holo_config::{Config, Key};
use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;

use crate::manifest::is_timestamp;

/// Maximum number of failed or incomplete runs kept newer than the healthy
/// keep-last cutoff (or when zero healthy runs exist).
#[allow(dead_code)]
pub(crate) const MAX_RETAINED_UNHEALTHY: usize = 2;

/// Health classification of a Restic backup run in a repository.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunHealth {
    Healthy,
    Failed,
    Incomplete,
}

impl RunHealth {
    #[allow(dead_code)]
    pub(crate) const fn is_finished(self) -> bool {
        !matches!(self, Self::Incomplete)
    }
}

/// One grouped backup run in a Restic repository.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RepoRun {
    pub time: String,
    pub host: String,
    pub health: RunHealth,
}

/// Remote retention policy (`backup_keep_remote` + remote-only GFS keys).
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RemotePolicy {
    pub last: usize,
    pub daily: usize,
    pub weekly: usize,
    pub monthly: usize,
}

#[allow(dead_code)]
impl RemotePolicy {
    /// Builds a validated remote retention policy from `config`.
    pub(crate) fn from_config(config: &Config) -> Result<Self> {
        let policy = Self {
            last: opt_keep_count(config, Key::BackupKeepRemote)?,
            daily: opt_keep_count(config, Key::BackupKeepDaily)?,
            weekly: opt_keep_count(config, Key::BackupKeepWeekly)?,
            monthly: opt_keep_count(config, Key::BackupKeepMonthly)?,
        };
        policy.validate()?;
        Ok(policy)
    }

    pub(crate) fn validate(self) -> Result<()> {
        ensure!(
            self.last > 0 || self.daily > 0 || self.weekly > 0 || self.monthly > 0,
            "at least one of backup_keep_remote, backup_keep_daily, backup_keep_weekly, \
             or backup_keep_monthly must be at least 1"
        );
        Ok(())
    }
}

#[allow(dead_code)]
fn opt_keep_count(config: &Config, key: Key) -> Result<usize> {
    match config.get(key) {
        Some(value) => value
            .parse()
            .with_context(|| format!("read {}", key.name())),
        None => Ok(0),
    }
}

/// Loads the configured IANA time zone from system tzdata, or UTC when unset.
/// Fails closed if a configured zone cannot be loaded so expiry never silently
/// falls back to UTC.
#[allow(dead_code)]
pub(crate) fn load_timezone(name: Option<&str>) -> Result<TimeZone> {
    let Some(name) = name else {
        return Ok(TimeZone::UTC);
    };
    if name.eq_ignore_ascii_case("UTC") || name.eq_ignore_ascii_case("Etc/UTC") {
        return Ok(TimeZone::UTC);
    }
    TimeZone::get(name).with_context(|| {
        format!(
            "cannot load configured timezone `{name}` for backup retention; \
             install system tzdata or check `timezone`"
        )
    })
}

/// Result of planning local Restic repository retention (`keep_last` only).
#[allow(dead_code)]
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct LocalRetentionPlan {
    /// Expired run timestamps belonging to `host`, sorted oldest first.
    pub expire: Vec<String>,
    /// Runs belonging to other hosts (`(time, host)`), never expired.
    pub other_hosts: Vec<(String, String)>,
    /// Finished runs of `host` kept locally solely because they still await
    /// upload into the remote window.
    pub kept_not_uploaded: usize,
}

/// Result of planning remote uploads and remote expiry.
#[allow(dead_code)]
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct RemoteSyncPlan {
    /// Finished local run timestamps of `host` missing from remote and inside
    /// the remote retention window, sorted oldest first.
    pub uploads: Vec<String>,
    /// Run timestamps still protected from local deletion because they are in
    /// the remote retention window and not yet confirmed on the remote.
    pub protected_local: BTreeSet<String>,
}

/// Plans local retention using keep-last ONLY (`backup_keep_local`), ignoring
/// remote GFS keys.
#[allow(dead_code)]
pub(crate) fn plan_local(
    local: &[RepoRun],
    host: &str,
    keep_local: usize,
    protected_local: &BTreeSet<String>,
) -> LocalRetentionPlan {
    let mut plan = LocalRetentionPlan::default();
    let mut own: Vec<&RepoRun> = Vec::new();
    for run in local {
        if !is_timestamp(run.time.as_bytes()) {
            continue;
        }
        if run.host == host {
            own.push(run);
        } else {
            plan.other_hosts.push((run.time.clone(), run.host.clone()));
        }
    }
    let kept = kept_local_set(&own, keep_local);
    let mut expire = Vec::new();
    for run in own {
        if kept.contains(run.time.as_str()) {
            continue;
        }
        if run.health.is_finished() && protected_local.contains(&run.time) {
            plan.kept_not_uploaded += 1;
        } else {
            expire.push(run.time.clone());
        }
    }
    expire.sort_unstable();
    expire.dedup();
    plan.expire = expire;
    plan.other_hosts.sort_unstable();
    plan
}

/// Computes which finished local runs of `host` belong in the remote window
/// and still need to be copied via `restic copy`.
#[allow(dead_code)]
pub(crate) fn plan_remote_uploads(
    local: &[RepoRun],
    confirmed_remote: &[RepoRun],
    host: &str,
    policy: RemotePolicy,
    tz: &TimeZone,
) -> Result<RemoteSyncPlan> {
    policy.validate()?;
    let remote_confirmed: BTreeSet<&str> = confirmed_remote
        .iter()
        .filter(|run| run.host == host && is_timestamp(run.time.as_bytes()))
        .map(|run| run.time.as_str())
        .collect();
    let pending: Vec<&RepoRun> = local
        .iter()
        .filter(|run| {
            run.host == host
                && run.health.is_finished()
                && is_timestamp(run.time.as_bytes())
                && !remote_confirmed.contains(run.time.as_str())
        })
        .collect();
    let mut combined: Vec<&RepoRun> = confirmed_remote
        .iter()
        .filter(|run| run.host == host && is_timestamp(run.time.as_bytes()))
        .collect();
    combined.extend(pending.iter().copied());
    let kept = kept_remote_set(&combined, policy, tz)?;

    let mut uploads: Vec<String> = pending
        .into_iter()
        .filter(|run| kept.contains(run.time.as_str()))
        .map(|run| run.time.clone())
        .collect();
    uploads.sort_unstable();
    uploads.dedup();
    let protected_local: BTreeSet<String> = uploads.iter().cloned().collect();
    Ok(RemoteSyncPlan {
        uploads,
        protected_local,
    })
}

/// Computes expired remote run timestamps of `host` from confirmed remote runs
/// only, sorted oldest first. Runs of other hosts are never expired.
#[allow(dead_code)]
pub(crate) fn plan_remote_expiry(
    confirmed_remote: &[RepoRun],
    host: &str,
    policy: RemotePolicy,
    tz: &TimeZone,
) -> Result<Vec<String>> {
    policy.validate()?;
    let own: Vec<&RepoRun> = confirmed_remote
        .iter()
        .filter(|run| run.host == host && is_timestamp(run.time.as_bytes()))
        .collect();
    let kept = kept_remote_set(&own, policy, tz)?;
    let mut expire: Vec<String> = own
        .into_iter()
        .filter(|run| !kept.contains(run.time.as_str()))
        .map(|run| run.time.clone())
        .collect();
    expire.sort_unstable();
    expire.dedup();
    Ok(expire)
}

fn kept_local_set<'a>(runs: &[&'a RepoRun], keep_local: usize) -> BTreeSet<&'a str> {
    let healthy = sorted_healthy_desc(runs);
    let kept_last: Vec<&'a str> = healthy.iter().take(keep_local).copied().collect();
    let cutoff = cutoff_for_unhealthy(&healthy, &kept_last, keep_local);
    let mut kept: BTreeSet<&'a str> = kept_last.into_iter().collect();
    kept.extend(kept_unhealthy(runs, cutoff));
    kept
}

fn kept_remote_set<'a>(
    runs: &[&'a RepoRun],
    policy: RemotePolicy,
    tz: &TimeZone,
) -> Result<BTreeSet<&'a str>> {
    let healthy = sorted_healthy_desc(runs);
    let kept_last: Vec<&'a str> = healthy.iter().take(policy.last).copied().collect();
    let cutoff = cutoff_for_unhealthy(&healthy, &kept_last, policy.last);
    let mut kept: BTreeSet<&'a str> = kept_last.into_iter().collect();
    if policy.daily > 0 || policy.weekly > 0 || policy.monthly > 0 {
        collect_gfs_buckets(&healthy, policy, tz, &mut kept)?;
    }
    kept.extend(kept_unhealthy(runs, cutoff));
    Ok(kept)
}

fn sorted_healthy_desc<'a>(runs: &[&'a RepoRun]) -> Vec<&'a str> {
    let mut healthy: Vec<&'a str> = runs
        .iter()
        .filter(|run| run.health == RunHealth::Healthy)
        .map(|run| run.time.as_str())
        .collect();
    healthy.sort_unstable_by(|a, b| b.cmp(a));
    healthy.dedup();
    healthy
}

fn cutoff_for_unhealthy<'a>(
    healthy_desc: &[&'a str],
    kept_last: &[&'a str],
    keep_last: usize,
) -> Option<&'a str> {
    if keep_last == 0 {
        healthy_desc.first().copied()
    } else {
        kept_last.last().copied()
    }
}

fn kept_unhealthy<'a>(runs: &[&'a RepoRun], cutoff: Option<&str>) -> Vec<&'a str> {
    let mut unhealthy: Vec<&'a str> = runs
        .iter()
        .filter(|run| run.health != RunHealth::Healthy)
        .map(|run| run.time.as_str())
        .filter(|&time| cutoff.is_none_or(|min| time > min))
        .collect();
    unhealthy.sort_unstable_by(|a, b| b.cmp(a));
    unhealthy.dedup();
    unhealthy.truncate(MAX_RETAINED_UNHEALTHY);
    unhealthy
}

fn collect_gfs_buckets<'a>(
    healthy_desc: &[&'a str],
    policy: RemotePolicy,
    tz: &TimeZone,
    kept: &mut BTreeSet<&'a str>,
) -> Result<()> {
    let mut days = BTreeSet::new();
    let mut weeks = BTreeSet::new();
    let mut months = BTreeSet::new();
    for &time in healthy_desc {
        let date = tz.to_datetime(parse_run_timestamp(time)?).date();
        let day = (date.year(), date.month(), date.day());
        if days.len() < policy.daily && days.insert(day) {
            kept.insert(time);
        }
        let iso = date.iso_week_date();
        let week = (iso.year(), iso.week());
        if weeks.len() < policy.weekly && weeks.insert(week) {
            kept.insert(time);
        }
        let month = (date.year(), date.month());
        if months.len() < policy.monthly && months.insert(month) {
            kept.insert(time);
        }
    }
    Ok(())
}

fn parse_run_timestamp(time: &str) -> Result<Timestamp> {
    ensure!(
        is_timestamp(time.as_bytes()),
        "invalid backup run timestamp `{time}`"
    );
    let year: i16 = time[0..4].parse()?;
    let month: i8 = time[4..6].parse()?;
    let day: i8 = time[6..8].parse()?;
    let hour: i8 = time[9..11].parse()?;
    let minute: i8 = time[11..13].parse()?;
    let second: i8 = time[13..15].parse()?;
    let dt = DateTime::new(year, month, day, hour, minute, second, 0)
        .with_context(|| format!("invalid calendar date in backup run `{time}`"))?;
    TimeZone::UTC
        .to_timestamp(dt)
        .map_err(|err| anyhow::anyhow!("cannot convert backup run `{time}` to UTC: {err}"))
}

pub(crate) struct LocalRun {
    pub name: String,
    pub host: Option<String>,
    pub healthy: bool,
}

impl LocalRun {
    fn time(&self) -> Option<&str> {
        let time = self.name.strip_suffix(".partial").unwrap_or(&self.name);
        is_timestamp(time.as_bytes()).then_some(time)
    }

    pub(crate) fn finished(&self) -> bool {
        self.time() == Some(self.name.as_str())
    }
}

#[derive(Default)]
pub(crate) struct LocalPlan<'a> {
    pub delete: Vec<&'a str>,
    pub other_hosts: Vec<(&'a str, &'a str)>,
    pub kept_not_uploaded: usize,
}

pub(crate) fn local_plan<'a>(
    local: &'a [LocalRun],
    host: &str,
    keep: usize,
    remote: Option<&RemotePlan<'_>>,
) -> LocalPlan<'a> {
    if keep == 0 {
        return local_plan_zero(local, host, remote);
    }
    let oldest = oldest_healthy(
        local
            .iter()
            .filter(|run| run.finished() && run.healthy && run.host.as_deref() == Some(host))
            .filter(|run| remote.is_none_or(|remote| remote.counts_locally(&run.name)))
            .map(|run| run.name.as_str()),
        keep,
    );
    let mut plan = LocalPlan::default();
    for run in local {
        let Some(time) = run.time() else { continue };
        if let Some(other) = run.host.as_deref().filter(|&name| name != host) {
            plan.other_hosts.push((&run.name, other));
        } else if oldest.is_some_and(|cutoff| time < cutoff) {
            // Only a finished run of this host can be uploaded, so only
            // such a run waits for the remote.
            let uploadable = run.finished() && run.host.as_deref() == Some(host);
            if uploadable && remote.is_some_and(|remote| remote.protects(time)) {
                plan.kept_not_uploaded += 1;
            } else {
                plan.delete.push(&run.name);
            }
        }
    }
    plan
}

struct ZeroCutoffs<'a> {
    confirmed_oldest: Option<&'a str>,
    newest_healthy: Option<&'a str>,
    checks_ok: bool,
}

fn local_plan_zero<'a>(
    local: &'a [LocalRun],
    host: &str,
    remote: Option<&RemotePlan<'_>>,
) -> LocalPlan<'a> {
    let mut plan = LocalPlan::default();
    let cutoffs = remote.map(|remote| ZeroCutoffs {
        confirmed_oldest: remote.confirmed_oldest(),
        newest_healthy: remote.newest_healthy_uploaded(),
        checks_ok: remote.failed_checks.is_empty(),
    });
    for run in local {
        let Some(time) = run.time() else { continue };
        if let Some(other) = run.host.as_deref().filter(|&name| name != host) {
            plan.other_hosts.push((&run.name, other));
            continue;
        }
        if let (Some(remote), Some(cutoffs)) = (remote, cutoffs.as_ref()) {
            classify_zero_local(run, host, time, remote, cutoffs, &mut plan);
        }
    }
    plan
}

fn zero_deletes_finished(
    name: &str,
    time: &str,
    remote: &RemotePlan<'_>,
    cutoffs: &ZeroCutoffs<'_>,
) -> bool {
    remote.uploaded.contains_key(name)
        || (cutoffs.checks_ok && cutoffs.confirmed_oldest.is_some_and(|cutoff| time < cutoff))
}

fn classify_zero_local<'a>(
    run: &'a LocalRun,
    host: &str,
    time: &str,
    remote: &RemotePlan<'_>,
    cutoffs: &ZeroCutoffs<'_>,
    plan: &mut LocalPlan<'a>,
) {
    if run.finished() && run.host.as_deref() == Some(host) {
        if zero_deletes_finished(&run.name, time, remote, cutoffs) {
            plan.delete.push(&run.name);
        } else if remote.protects(time) {
            plan.kept_not_uploaded += 1;
        }
    } else if cutoffs.checks_ok && cutoffs.newest_healthy.is_some_and(|newest| time < newest) {
        plan.delete.push(&run.name);
    }
}

pub(crate) fn preview_zero_plan<'a>(
    local: &'a [LocalRun],
    host: &str,
    planned_time: &str,
    planned_healthy: bool,
) -> LocalPlan<'a> {
    let mut plan = LocalPlan::default();
    for run in local {
        let Some(time) = run.time() else { continue };
        if let Some(other) = run.host.as_deref().filter(|&name| name != host) {
            plan.other_hosts.push((&run.name, other));
        } else if planned_healthy && preview_zero_deletes(run, host, time, planned_time) {
            plan.delete.push(&run.name);
        }
    }
    plan
}

fn preview_zero_deletes(run: &LocalRun, host: &str, time: &str, planned_time: &str) -> bool {
    (run.finished() && run.host.as_deref() == Some(host)) || time < planned_time
}

pub(crate) struct RemotePlan<'a> {
    pub uploads: Vec<&'a LocalRun>,
    pub uploaded: BTreeMap<String, bool>,
    /// Runs whose archives failed their check in this pass.
    pub failed_checks: BTreeSet<String>,
    oldest: Option<String>,
    keep: usize,
}

impl<'a> RemotePlan<'a> {
    pub(crate) fn new(
        local: &'a [LocalRun],
        mut uploaded: BTreeMap<String, bool>,
        host: &str,
        keep: usize,
    ) -> Self {
        uploaded.retain(|name, _| is_timestamp(name.as_bytes()));
        let pending = local.iter().filter(|run| {
            run.finished() && run.host.as_deref() == Some(host) && !uploaded.contains_key(&run.name)
        });
        let oldest = oldest_healthy(
            uploaded
                .iter()
                .filter_map(|(name, &healthy)| healthy.then_some(name.as_str()))
                .chain(
                    pending
                        .clone()
                        .filter(|run| run.healthy)
                        .map(|run| run.name.as_str()),
                ),
            keep,
        )
        .map(str::to_owned);
        let mut uploads: Vec<_> = pending
            .filter(|run| in_window(&run.name, oldest.as_deref()))
            .collect();
        uploads.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        Self {
            uploads,
            uploaded,
            failed_checks: BTreeSet::new(),
            oldest,
            keep,
        }
    }

    /// Whether the local run `name` counts toward `backup_keep_local`. After
    /// a failed check in this pass, other local runs may be damaged too, so
    /// only runs confirmed on the remote count. A run that failed its check
    /// is never among them.
    fn counts_locally(&self, name: &str) -> bool {
        self.failed_checks.is_empty() || self.uploaded.contains_key(name)
    }

    fn protects(&self, time: &str) -> bool {
        !self.uploaded.contains_key(time) && in_window(time, self.oldest.as_deref())
    }

    fn confirmed_oldest(&self) -> Option<&str> {
        self.confirmed_oldest_for(self.keep)
    }

    fn confirmed_oldest_for(&self, keep: usize) -> Option<&str> {
        oldest_healthy(
            self.uploaded
                .iter()
                .filter_map(|(name, &healthy)| healthy.then_some(name.as_str())),
            keep,
        )
    }

    fn newest_healthy_uploaded(&self) -> Option<&str> {
        self.uploaded
            .iter()
            .filter_map(|(name, &healthy)| healthy.then_some(name.as_str()))
            .max()
    }

    pub(crate) fn pending_count(&self) -> usize {
        self.uploads
            .iter()
            .filter(|run| !self.uploaded.contains_key(&run.name))
            .count()
    }

    pub(crate) fn expiries(&self, keep: usize) -> Vec<&str> {
        // Count only confirmed uploads. A newer run that failed to upload
        // cannot push a healthy remote copy out.
        let oldest = self.confirmed_oldest_for(keep);
        self.uploaded
            .keys()
            .map(String::as_str)
            .filter(|name| !in_window(name, oldest))
            .collect()
    }
}

fn in_window(time: &str, oldest: Option<&str>) -> bool {
    oldest.is_none_or(|cutoff| time >= cutoff)
}

fn oldest_healthy<'a>(names: impl Iterator<Item = &'a str>, keep: usize) -> Option<&'a str> {
    let mut healthy: Vec<_> = names.collect();
    healthy.sort_unstable();
    healthy
        .len()
        .checked_sub(keep)
        .and_then(|index| healthy.get(index).copied())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "20000101T000000Z";
    const SECOND: &str = "20000102T000000Z";
    const THIRD: &str = "20000103T000000Z";
    const FOURTH: &str = "20000104T000000Z";
    const FIFTH: &str = "20000105T000000Z";
    const PARTIAL: &str = "20000101T000000Z.partial";

    fn run(name: &str, healthy: bool) -> LocalRun {
        LocalRun {
            name: name.into(),
            host: Some("new".into()),
            healthy,
        }
    }

    fn other_host(name: &str) -> LocalRun {
        LocalRun {
            host: Some("old".into()),
            ..run(name, true)
        }
    }

    fn complete_uploads(plan: &mut RemotePlan<'_>) {
        for run in &plan.uploads {
            plan.uploaded.insert(run.name.clone(), run.healthy);
        }
    }

    fn upload_names<'a>(plan: &RemotePlan<'a>) -> Vec<&'a str> {
        plan.uploads.iter().map(|run| run.name.as_str()).collect()
    }

    #[test]
    fn local_retention_only_deletes_run_names_older_than_the_healthy_cutoff() {
        let local = [
            run("keep-me", true),
            run(PARTIAL, false),
            run(SECOND, true),
            run(THIRD, true),
            run(FOURTH, true),
            run(FIFTH, false),
            run("20000106T000000Z.partial", true),
        ];
        let plan = local_plan(&local, "new", 2, None);
        assert_eq!(plan.delete, [PARTIAL, SECOND]);
    }

    #[test]
    fn too_few_healthy_runs_protect_all_local_runs() {
        let local = [run(PARTIAL, false), run(SECOND, true), run(THIRD, false)];
        assert_eq!(local_plan(&local, "new", 2, None).delete, [] as [&str; 0]);
    }

    #[test]
    fn local_retention_preserves_runs_of_other_hosts() {
        let local = [other_host(FIRST), run(SECOND, true), run(THIRD, true)];
        let plan = local_plan(&local, "new", 1, None);
        assert_eq!(plan.delete, [SECOND]);
        assert_eq!(plan.other_hosts, [(FIRST, "old")]);
    }

    #[test]
    fn newer_runs_of_another_host_do_not_push_out_our_healthy_run() {
        let local = [run(FIRST, true), other_host(SECOND), other_host(THIRD)];
        let plan = local_plan(&local, "new", 1, None);
        assert_eq!(plan.delete, [] as [&str; 0]);
        assert_eq!(plan.other_hosts, [(SECOND, "old"), (THIRD, "old")]);
    }

    #[test]
    fn remote_window_never_protects_folders_that_cannot_be_uploaded() {
        let unreadable = LocalRun {
            host: None,
            ..run(FIRST, false)
        };
        let local = [
            unreadable,
            run(PARTIAL, false),
            run(SECOND, true),
            run(THIRD, true),
        ];
        let uploaded = BTreeMap::from([(SECOND.into(), true), (THIRD.into(), true)]);
        let remote = RemotePlan::new(&local, uploaded, "new", 14);
        let plan = local_plan(&local, "new", 1, Some(&remote));
        assert_eq!(plan.delete, [FIRST, PARTIAL, SECOND]);
        assert_eq!(plan.kept_not_uploaded, 0);
    }

    #[test]
    fn a_run_that_failed_its_upload_check_keeps_the_older_healthy_run() {
        let local = [run(FIRST, true), run(SECOND, true)];
        let mut remote = RemotePlan::new(&local, BTreeMap::new(), "new", 1);
        remote.failed_checks.insert(SECOND.into());
        assert_eq!(
            local_plan(&local, "new", 1, Some(&remote)).delete,
            [] as [&str; 0]
        );

        let later = [run(FIRST, true), run(SECOND, true), run(THIRD, true)];
        let uploaded = BTreeMap::from([(FIRST.into(), true), (THIRD.into(), true)]);
        let mut remote = RemotePlan::new(&later, uploaded, "new", 1);
        remote.failed_checks.insert(SECOND.into());
        assert_eq!(
            local_plan(&later, "new", 1, Some(&remote)).delete,
            [FIRST, SECOND]
        );
    }

    #[test]
    fn after_a_failed_check_only_uploaded_runs_count_locally() {
        let local = [run(FIRST, true), run(SECOND, true), run(THIRD, true)];
        let mut remote = RemotePlan::new(&local, BTreeMap::new(), "new", 1);
        remote.failed_checks.insert(THIRD.into());
        assert_eq!(
            local_plan(&local, "new", 1, Some(&remote)).delete,
            [] as [&str; 0]
        );

        let later = [
            run(FIRST, true),
            run(SECOND, true),
            run(THIRD, true),
            run(FOURTH, true),
        ];
        let uploaded = BTreeMap::from([(FOURTH.into(), true)]);
        let mut remote = RemotePlan::new(&later, uploaded, "new", 1);
        remote.failed_checks.insert(THIRD.into());
        assert_eq!(
            local_plan(&later, "new", 1, Some(&remote)).delete,
            [FIRST, SECOND, THIRD]
        );
    }

    #[test]
    fn upload_does_not_select_partials_other_hosts_or_non_run_names() {
        let local = [
            run(PARTIAL, true),
            other_host(SECOND),
            run("keep-me", true),
            run(THIRD, true),
        ];
        let plan = RemotePlan::new(&local, BTreeMap::new(), "new", 2);
        assert_eq!(upload_names(&plan), [THIRD]);
    }

    #[test]
    fn failed_runs_and_failed_uploads_do_not_displace_healthy_remote_runs() {
        let local = [run(THIRD, false), run(FOURTH, false)];
        let uploaded = BTreeMap::from([(FIRST.into(), true), (SECOND.into(), true)]);
        let mut plan = RemotePlan::new(&local, uploaded, "new", 2);
        assert_eq!(upload_names(&plan), [THIRD, FOURTH]);
        complete_uploads(&mut plan);
        assert_eq!(plan.expiries(2), [] as [&str; 0]);

        let newer = [run(FIFTH, true)];
        let plan = RemotePlan::new(&newer, plan.uploaded, "new", 2);
        assert_eq!(upload_names(&plan), [FIFTH]);
        assert_eq!(plan.expiries(2), [] as [&str; 0]);
    }

    #[test]
    fn a_candidate_in_the_remote_window_stays_until_its_upload_succeeds() {
        let local = [run(FIRST, true), run(SECOND, true), run(THIRD, true)];
        let mut plan = RemotePlan::new(&local, BTreeMap::new(), "new", 2);
        let before = local_plan(&local, "new", 1, Some(&plan));
        assert_eq!(before.delete, [FIRST]);
        assert_eq!(before.kept_not_uploaded, 1);
        complete_uploads(&mut plan);
        let after = local_plan(&local, "new", 1, Some(&plan));
        assert_eq!(after.delete, [FIRST, SECOND]);
        assert_eq!(after.kept_not_uploaded, 0);
    }

    #[test]
    fn consecutive_catchups_keep_one_local_and_two_remote_runs() {
        let local = [
            run(FIRST, true),
            run(SECOND, true),
            run(THIRD, true),
            run(FOURTH, true),
        ];
        let mut first = RemotePlan::new(&local, BTreeMap::new(), "new", 2);
        assert_eq!(upload_names(&first), [THIRD, FOURTH]);
        complete_uploads(&mut first);
        assert_eq!(first.expiries(2), [] as [&str; 0]);
        assert_eq!(
            local_plan(&local, "new", 1, Some(&first)).delete,
            [FIRST, SECOND, THIRD]
        );

        let local = [run(FOURTH, true), run(FIFTH, true)];
        let mut second = RemotePlan::new(&local, first.uploaded, "new", 2);
        assert_eq!(upload_names(&second), [FIFTH]);
        complete_uploads(&mut second);
        assert_eq!(second.expiries(2), [THIRD]);
        assert_eq!(local_plan(&local, "new", 1, Some(&second)).delete, [FOURTH]);
    }

    #[test]
    fn remote_expiry_removes_uploaded_failed_runs_as_well_as_healthy_ones_before_the_cutoff() {
        let uploaded = BTreeMap::from([
            ("keep-me".into(), true),
            (FIRST.into(), true),
            (SECOND.into(), false),
            (THIRD.into(), true),
            (FOURTH.into(), true),
        ]);
        let plan = RemotePlan::new(&[], uploaded, "new", 2);
        assert_eq!(plan.expiries(2), [FIRST, SECOND]);
    }

    #[test]
    fn zero_local_retention_without_remote_deletes_nothing_and_notes_other_hosts() {
        let local = [
            run("keep-me", true),
            other_host(FIRST),
            run(PARTIAL, false),
            run(SECOND, true),
        ];
        let plan = local_plan(&local, "new", 0, None);
        assert_eq!(plan.delete, [] as [&str; 0]);
        assert_eq!(plan.other_hosts, [(FIRST, "old")]);
        assert_eq!(plan.kept_not_uploaded, 0);
    }

    #[test]
    fn zero_local_retention_deletes_confirmed_upload_and_preserves_other_hosts() {
        let local = [run("keep-me", true), other_host(FIRST), run(SECOND, true)];
        let uploaded = BTreeMap::from([(SECOND.into(), true)]);
        let remote = RemotePlan::new(&local, uploaded, "new", 1);
        let plan = local_plan(&local, "new", 0, Some(&remote));
        assert_eq!(plan.delete, [SECOND]);
        assert_eq!(plan.other_hosts, [(FIRST, "old")]);
        assert_eq!(plan.kept_not_uploaded, 0);
    }

    #[test]
    fn zero_local_retention_keeps_older_run_when_newer_fails_pre_upload_check() {
        let local = [run(FIRST, true), run(SECOND, true)];
        let mut remote = RemotePlan::new(&local, BTreeMap::new(), "new", 1);
        remote.failed_checks.insert(SECOND.into());
        let plan = local_plan(&local, "new", 0, Some(&remote));
        assert_eq!(plan.delete, [] as [&str; 0]);
        assert_eq!(plan.kept_not_uploaded, 1);
        assert_eq!(remote.pending_count(), 1);
    }

    #[test]
    fn zero_local_retention_keeps_older_run_when_newer_fails_network_upload() {
        let local = [run(FIRST, true), run(SECOND, true)];
        let remote = RemotePlan::new(&local, BTreeMap::new(), "new", 1);
        let plan = local_plan(&local, "new", 0, Some(&remote));
        assert_eq!(plan.delete, [] as [&str; 0]);
        assert_eq!(plan.kept_not_uploaded, 1);
        assert_eq!(remote.pending_count(), 1);
    }

    #[test]
    fn zero_local_retention_deletes_expired_run_only_when_confirmed_window_is_full() {
        let local = [run(FIRST, true), run(SECOND, true)];
        let mut remote = RemotePlan::new(&local, BTreeMap::new(), "new", 1);
        complete_uploads(&mut remote);
        let plan = local_plan(&local, "new", 0, Some(&remote));
        assert_eq!(plan.delete, [FIRST, SECOND]);
        assert_eq!(plan.kept_not_uploaded, 0);

        let local = [run(FIRST, true), run(SECOND, true), run(THIRD, true)];
        let uploaded = BTreeMap::from([(THIRD.into(), true)]);
        let remote = RemotePlan::new(&local, uploaded, "new", 2);
        let plan = local_plan(&local, "new", 0, Some(&remote));
        assert_eq!(plan.delete, [THIRD]);
        assert_eq!(plan.kept_not_uploaded, 1);
        assert_eq!(remote.pending_count(), 1);
    }

    #[test]
    fn zero_local_retention_with_failed_check_deletes_only_confirmed_uploads() {
        let local = [run(FIRST, true), run(SECOND, true), run(THIRD, true)];
        let uploaded = BTreeMap::from([(SECOND.into(), true)]);
        let mut remote = RemotePlan::new(&local, uploaded, "new", 1);
        remote.failed_checks.insert(THIRD.into());
        let plan = local_plan(&local, "new", 0, Some(&remote));
        assert_eq!(plan.delete, [SECOND]);
        assert_eq!(plan.kept_not_uploaded, 1);
    }

    #[test]
    fn zero_local_retention_deletes_partials_only_before_confirmed_healthy_remote() {
        let manifestless = LocalRun {
            host: None,
            ..run(FIRST, false)
        };
        let newer_partial = "20000104T000000Z.partial";
        let local = [
            manifestless,
            run(PARTIAL, false),
            run(SECOND, true),
            run(newer_partial, false),
        ];
        let uploaded = BTreeMap::from([(SECOND.into(), true)]);
        let remote = RemotePlan::new(&local, uploaded, "new", 1);
        let plan = local_plan(&local, "new", 0, Some(&remote));
        assert_eq!(plan.delete, [FIRST, PARTIAL, SECOND]);

        let mut with_check_fail =
            RemotePlan::new(&local, BTreeMap::from([(SECOND.into(), true)]), "new", 1);
        with_check_fail.failed_checks.insert(THIRD.into());
        assert_eq!(
            local_plan(&local, "new", 0, Some(&with_check_fail)).delete,
            [SECOND]
        );

        let unhealthy_only =
            RemotePlan::new(&local, BTreeMap::from([(SECOND.into(), false)]), "new", 1);
        assert_eq!(
            local_plan(&local, "new", 0, Some(&unhealthy_only)).delete,
            [SECOND]
        );
    }

    #[test]
    fn preview_zero_plan_lists_new_and_older_runs_only_when_healthy() {
        let manifestless = LocalRun {
            host: None,
            ..run(FIRST, false)
        };
        let newer_partial = "20000105T000000Z.partial";
        let local = [
            run("keep-me", true),
            other_host(SECOND),
            manifestless,
            run(PARTIAL, false),
            run(THIRD, true),
            run(FOURTH, true),
            run(newer_partial, false),
        ];
        let healthy = preview_zero_plan(&local, "new", FOURTH, true);
        assert_eq!(healthy.delete, [FIRST, PARTIAL, THIRD, FOURTH]);
        assert_eq!(healthy.other_hosts, [(SECOND, "old")]);

        let unhealthy = preview_zero_plan(&local, "new", FOURTH, false);
        assert_eq!(unhealthy.delete, [] as [&str; 0]);
        assert_eq!(unhealthy.other_hosts, [(SECOND, "old")]);
    }

    fn repo_run(time: &str, host: &str, health: RunHealth) -> RepoRun {
        RepoRun {
            time: time.to_owned(),
            host: host.to_owned(),
            health,
        }
    }

    #[test]
    fn remote_policy_rejects_all_zero_and_unreadable_timezone_fails_closed() {
        let zero = RemotePolicy {
            last: 0,
            daily: 0,
            weekly: 0,
            monthly: 0,
        };
        let err = zero.validate().unwrap_err().to_string();
        assert!(err.contains("backup_keep_remote"), "{err}");
        assert!(err.contains("backup_keep_monthly"), "{err}");

        assert_eq!(load_timezone(None).unwrap(), TimeZone::UTC);
        let tz_err = load_timezone(Some("Mars/Olympus")).unwrap_err().to_string();
        assert!(tz_err.contains("Mars/Olympus"), "{tz_err}");
    }

    #[test]
    fn local_retention_uses_keep_last_only_while_remote_applies_gfs() {
        let runs: Vec<RepoRun> = (1..=7)
            .map(|day| {
                repo_run(
                    &format!("202611{day:02}T030000Z"),
                    "nuc",
                    RunHealth::Healthy,
                )
            })
            .collect();
        let remote_policy = RemotePolicy {
            last: 0,
            daily: 7,
            weekly: 0,
            monthly: 0,
        };
        let tz = TimeZone::UTC;

        let remote_expired = plan_remote_expiry(&runs, "nuc", remote_policy, &tz).unwrap();
        assert!(remote_expired.is_empty(), "{remote_expired:?}");

        let local = plan_local(&runs, "nuc", 1, &BTreeSet::new());
        assert_eq!(local.expire.len(), 6);
        assert!(!local.expire.contains(&"20261107T030000Z".to_owned()));
    }

    #[test]
    fn gfs_retention_respects_timezone_dst_and_iso_week_year_boundaries() {
        let ny = load_timezone(Some("America/New_York")).unwrap();
        // 2026-11-01 04:30Z is 00:30 EDT (Nov 1); 2026-11-01 06:30Z is 01:30 EST
        // after fall-back (still Nov 1, newer -> wins Nov 1 daily slot).
        // 2026-11-02 04:30Z is 2026-11-01 23:30 EST (still Nov 1 in NY, NOT Nov 2!).
        let dst_runs = vec![
            repo_run("20261101T043000Z", "nuc", RunHealth::Healthy),
            repo_run("20261101T063000Z", "nuc", RunHealth::Healthy),
            repo_run("20261102T043000Z", "nuc", RunHealth::Healthy),
        ];
        let policy = RemotePolicy {
            last: 0,
            daily: 1,
            weekly: 0,
            monthly: 0,
        };
        let expired = plan_remote_expiry(&dst_runs, "nuc", policy, &ny).unwrap();
        assert_eq!(expired, ["20261101T043000Z", "20261101T063000Z"]);

        // 2026-12-31 and 2027-01-01 are in the same ISO week (2026-W53), while
        // 2027-01-04 begins 2027-W01.
        let iso_runs = vec![
            repo_run("20261231T120000Z", "nuc", RunHealth::Healthy),
            repo_run("20270101T120000Z", "nuc", RunHealth::Healthy),
            repo_run("20270104T120000Z", "nuc", RunHealth::Healthy),
        ];
        let weekly = RemotePolicy {
            last: 0,
            daily: 0,
            weekly: 2,
            monthly: 0,
        };
        let expired_iso = plan_remote_expiry(&iso_runs, "nuc", weekly, &TimeZone::UTC).unwrap();
        assert_eq!(expired_iso, ["20261231T120000Z"]);
    }

    #[test]
    fn repeated_failed_and_incomplete_runs_are_capped_at_two_without_displacing_healthy() {
        let runs = vec![
            repo_run("20261201T030000Z", "nuc", RunHealth::Healthy),
            repo_run("20261202T030000Z", "nuc", RunHealth::Failed),
            repo_run("20261203T030000Z", "nuc", RunHealth::Incomplete),
            repo_run("20261204T030000Z", "nuc", RunHealth::Failed),
            repo_run("20261205T030000Z", "nuc", RunHealth::Failed),
        ];
        let policy = RemotePolicy {
            last: 1,
            daily: 0,
            weekly: 0,
            monthly: 0,
        };
        let expired = plan_remote_expiry(&runs, "nuc", policy, &TimeZone::UTC).unwrap();
        assert_eq!(expired, ["20261202T030000Z", "20261203T030000Z"]);

        // Zero healthy runs still caps retained failed/incomplete runs at 2.
        let only_bad = vec![
            repo_run("20261202T030000Z", "nuc", RunHealth::Failed),
            repo_run("20261203T030000Z", "nuc", RunHealth::Incomplete),
            repo_run("20261204T030000Z", "nuc", RunHealth::Failed),
        ];
        let expired_bad = plan_remote_expiry(&only_bad, "nuc", policy, &TimeZone::UTC).unwrap();
        assert_eq!(expired_bad, ["20261202T030000Z"]);
    }

    #[test]
    fn upload_planning_protects_uncopied_finished_runs_and_ignores_other_hosts() {
        let local = vec![
            repo_run("20261201T030000Z", "other", RunHealth::Healthy),
            repo_run("20261201T030000Z", "nuc", RunHealth::Incomplete),
            repo_run("20261202T030000Z", "nuc", RunHealth::Healthy),
            repo_run("20261203T030000Z", "nuc", RunHealth::Healthy),
            repo_run("20261204T030000Z", "nuc", RunHealth::Healthy),
        ];
        let policy = RemotePolicy {
            last: 2,
            daily: 0,
            weekly: 0,
            monthly: 0,
        };
        let sync = plan_remote_uploads(&local, &[], "nuc", policy, &TimeZone::UTC).unwrap();
        assert_eq!(sync.uploads, ["20261203T030000Z", "20261204T030000Z"]);

        let local_plan = plan_local(&local, "nuc", 1, &sync.protected_local);
        // Incomplete 1201 and out-of-window 1202 expire; 1203 is protected awaiting upload;
        // 1204 is kept locally; other host is untouched.
        assert_eq!(local_plan.expire, ["20261201T030000Z", "20261202T030000Z"]);
        assert_eq!(local_plan.kept_not_uploaded, 1);
        assert_eq!(
            local_plan.other_hosts,
            [("20261201T030000Z".to_owned(), "other".to_owned())]
        );
    }
}

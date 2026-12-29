//! Pure-Rust local keep-last and remote GFS retention planner for Restic runs.

use std::collections::BTreeSet;

use anyhow::{Context as _, Result, ensure};
use holo_config::{Config, Key};
use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;

use crate::manifest::is_timestamp;

/// Maximum number of failed or incomplete runs kept newer than the healthy
/// keep-last cutoff (or when zero healthy runs exist).
pub(crate) const MAX_RETAINED_UNHEALTHY: usize = 2;

/// Health classification of a Restic backup run in a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunHealth {
    Healthy,
    Failed,
    Incomplete,
    /// Manifest verification failed transiently (e.g. `restic dump` error).
    /// Never counts as healthy (cannot displace intact runs), never expires,
    /// and never consumes a `MAX_RETAINED_UNHEALTHY` slot.
    Unverified,
}

impl RunHealth {
    pub(crate) const fn is_finished(self) -> bool {
        matches!(self, Self::Healthy | Self::Failed)
    }
}

/// One grouped backup run in a Restic repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RepoRun {
    pub time: String,
    pub host: String,
    pub health: RunHealth,
}

/// Remote retention policy (`backup_keep_remote` + remote-only GFS keys).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RemotePolicy {
    pub last: usize,
    pub daily: usize,
    pub weekly: usize,
    pub monthly: usize,
}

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
        if protected_local.contains(&run.time) {
            if run.health.is_finished() {
                plan.kept_not_uploaded += 1;
            }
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
        .filter(|run| {
            run.host == host && run.health.is_finished() && is_timestamp(run.time.as_bytes())
        })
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
        .filter(|run| {
            run.host == host && run.health.is_finished() && is_timestamp(run.time.as_bytes())
        })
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
    let mut protected_local: BTreeSet<String> = uploads.iter().cloned().collect();
    for run in local {
        if run.host == host
            && run.health == RunHealth::Unverified
            && is_timestamp(run.time.as_bytes())
            && !remote_confirmed.contains(run.time.as_str())
        {
            protected_local.insert(run.time.clone());
        }
    }
    Ok(RemoteSyncPlan {
        uploads,
        protected_local,
    })
}

/// Computes expired remote run timestamps of `host` from confirmed remote runs
/// only, sorted oldest first. Runs of other hosts are never expired.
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
    kept.extend(
        runs.iter()
            .filter(|run| run.health == RunHealth::Unverified)
            .map(|run| run.time.as_str()),
    );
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
    kept.extend(
        runs.iter()
            .filter(|run| run.health == RunHealth::Unverified)
            .map(|run| run.time.as_str()),
    );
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
        .filter(|run| matches!(run.health, RunHealth::Failed | RunHealth::Incomplete))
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

pub(crate) fn parse_run_timestamp(time: &str) -> Result<Timestamp> {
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

#[cfg(test)]
mod tests {
    use super::*;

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

    proptest::proptest! {
        #[test]
        fn proptest_pending_uploads_survive_zero_local_retention_until_confirmed(
            days in proptest::collection::btree_set(1..=28u8, 1..12),
        ) {
            let pending: Vec<_> = days
                .iter()
                .map(|day| repo_run(&format!("202602{day:02}T030000Z"), "host", RunHealth::Healthy))
                .collect();
            let expected: Vec<_> = pending.iter().map(|run| run.time.clone()).collect();
            let mut local = pending.clone();
            let old = "20260101T030000Z";
            local.push(repo_run(old, "host", RunHealth::Healthy));
            local.push(repo_run("20260301T030000Z", "host", RunHealth::Unverified));
            local.reverse();
            let policy = RemotePolicy { last: days.len(), daily: 0, weekly: 0, monthly: 0 };
            let plan = |remote: &[RepoRun]| {
                plan_remote_uploads(&local, remote, "host", policy, &TimeZone::UTC).unwrap()
            };

            let before = plan(&[]);
            assert_eq!(before.uploads, expected);
            let retained = plan_local(&local, "host", 0, &before.protected_local);
            assert_eq!(retained.expire, [old]);
            assert_eq!(retained.kept_not_uploaded, days.len());

            let after = plan(&pending);
            assert_eq!(after.uploads, Vec::<String>::new());
            let cleared = plan_local(&local, "host", 0, &after.protected_local);
            assert_eq!(cleared.expire, [vec![old.to_owned()], expected].concat());
        }

        #[test]
        fn proptest_daily_retention_keeps_the_latest_healthy_run_per_day(
            days in proptest::collection::btree_set(1..=28u8, 1..12),
            reverse in proptest::bool::ANY,
        ) {
            let mut runs = Vec::new();
            let mut expired = Vec::new();
            for day in &days {
                let early = format!("202602{day:02}T000000Z");
                runs.push(repo_run(&early, "host", RunHealth::Healthy));
                runs.push(repo_run(&format!("202602{day:02}T235959Z"), "host", RunHealth::Healthy));
                expired.push(early);
            }
            if reverse {
                runs.reverse();
            }
            let policy = RemotePolicy { last: 0, daily: days.len(), weekly: 0, monthly: 0 };
            assert_eq!(plan_remote_expiry(&runs, "host", policy, &TimeZone::UTC).unwrap(), expired);
        }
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

        // An incomplete remote run (interrupted copy) must NEVER count as
        // confirmed: it stays in `uploads` and `protected_local`.
        let incomplete_remote = vec![repo_run("20261203T030000Z", "nuc", RunHealth::Incomplete)];
        let retry_sync =
            plan_remote_uploads(&local, &incomplete_remote, "nuc", policy, &TimeZone::UTC).unwrap();
        assert_eq!(retry_sync.uploads, ["20261203T030000Z", "20261204T030000Z"]);
        assert!(retry_sync.protected_local.contains("20261203T030000Z"));

        let local_plan = plan_local(&local, "nuc", 1, &sync.protected_local);
        assert_eq!(local_plan.expire, ["20261201T030000Z", "20261202T030000Z"]);
        assert_eq!(local_plan.kept_not_uploaded, 1);
        assert_eq!(
            local_plan.other_hosts,
            [("20261201T030000Z".to_owned(), "other".to_owned())]
        );
    }

    #[test]
    fn unverified_runs_never_expire_never_displace_healthy_and_stay_protected() {
        let runs = vec![
            repo_run("20261201T030000Z", "nuc", RunHealth::Unverified),
            repo_run("20261202T030000Z", "nuc", RunHealth::Healthy),
            repo_run("20261203T030000Z", "nuc", RunHealth::Unverified),
            repo_run("20261204T030000Z", "nuc", RunHealth::Failed),
            repo_run("20261205T030000Z", "nuc", RunHealth::Incomplete),
        ];
        let policy = RemotePolicy {
            last: 1,
            daily: 0,
            weekly: 0,
            monthly: 0,
        };
        // Both Unverified runs stay, the Healthy run is NOT displaced, and
        // Unverified runs do not consume the two unhealthy slots (so both
        // Failed and Incomplete stay too).
        let expired = plan_remote_expiry(&runs, "nuc", policy, &TimeZone::UTC).unwrap();
        assert!(expired.is_empty(), "unexpected remote expiry: {expired:?}");

        let sync = plan_remote_uploads(&runs, &[], "nuc", policy, &TimeZone::UTC).unwrap();
        assert!(sync.protected_local.contains("20261201T030000Z"));
        assert!(sync.protected_local.contains("20261203T030000Z"));

        // Even if a subsequent pass treats a protected run as Incomplete,
        // `plan_local` honors `protected_local` regardless of health.
        let local = vec![
            repo_run("20261201T030000Z", "nuc", RunHealth::Incomplete),
            repo_run("20261202T030000Z", "nuc", RunHealth::Healthy),
        ];
        let protected = BTreeSet::from(["20261201T030000Z".to_owned()]);
        let local_plan = plan_local(&local, "nuc", 1, &protected);
        assert!(
            local_plan.expire.is_empty(),
            "protected run expired: {:?}",
            local_plan.expire
        );
    }

    #[test]
    fn remote_policy_from_config_reads_all_keys_and_utc_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |name| match name {
            "HOLO_BACKUP_KEEP_REMOTE" => Some("3".to_owned()),
            "HOLO_BACKUP_KEEP_DAILY" => Some("5".to_owned()),
            "HOLO_BACKUP_KEEP_WEEKLY" => Some("2".to_owned()),
            "HOLO_BACKUP_KEEP_MONTHLY" => Some("4".to_owned()),
            _ => None,
        })
        .unwrap();
        assert_eq!(
            RemotePolicy::from_config(&config).unwrap(),
            RemotePolicy {
                last: 3,
                daily: 5,
                weekly: 2,
                monthly: 4,
            }
        );

        let all_zero = Config::load_from(dir.path().join("z.toml"), |name| match name {
            "HOLO_BACKUP_KEEP_REMOTE"
            | "HOLO_BACKUP_KEEP_DAILY"
            | "HOLO_BACKUP_KEEP_WEEKLY"
            | "HOLO_BACKUP_KEEP_MONTHLY" => Some("0".to_owned()),
            _ => None,
        })
        .unwrap();
        assert!(RemotePolicy::from_config(&all_zero).is_err());

        // `Etc/UTC` short-circuits directly to `TimeZone::UTC` (canonical name `"UTC"`).
        assert_eq!(load_timezone(Some("UTC")).unwrap().iana_name(), Some("UTC"));
        assert_eq!(
            load_timezone(Some("Etc/UTC")).unwrap().iana_name(),
            Some("UTC")
        );
        assert_eq!(
            load_timezone(Some("etc/utc")).unwrap().iana_name(),
            Some("UTC")
        );
    }

    #[test]
    fn gfs_boundaries_monthly_only_and_zero_keep_local_cutoff() {
        let tz = TimeZone::UTC;

        // Monthly-only policy keeps exactly `monthly` distinct months and expires the rest.
        let months = vec![
            repo_run("20260901T030000Z", "nuc", RunHealth::Healthy),
            repo_run("20261001T030000Z", "nuc", RunHealth::Healthy),
            repo_run("20261015T030000Z", "nuc", RunHealth::Healthy),
            repo_run("20261101T030000Z", "nuc", RunHealth::Healthy),
        ];
        let monthly_only = RemotePolicy {
            last: 0,
            daily: 0,
            weekly: 0,
            monthly: 2,
        };
        assert_eq!(
            plan_remote_expiry(&months, "nuc", monthly_only, &tz).unwrap(),
            ["20260901T030000Z", "20261001T030000Z"]
        );

        // Daily=2 and Weekly=2 must not keep an extra bucket (`<` vs `<=`).
        let days = vec![
            repo_run("20261101T030000Z", "nuc", RunHealth::Healthy),
            repo_run("20261102T030000Z", "nuc", RunHealth::Healthy),
            repo_run("20261103T030000Z", "nuc", RunHealth::Healthy),
        ];
        assert_eq!(
            plan_remote_expiry(
                &days,
                "nuc",
                RemotePolicy {
                    last: 0,
                    daily: 2,
                    weekly: 0,
                    monthly: 0,
                },
                &tz,
            )
            .unwrap(),
            ["20261101T030000Z"]
        );
        let weeks = vec![
            repo_run("20261102T030000Z", "nuc", RunHealth::Healthy),
            repo_run("20261109T030000Z", "nuc", RunHealth::Healthy),
            repo_run("20261116T030000Z", "nuc", RunHealth::Healthy),
        ];
        assert_eq!(
            plan_remote_expiry(
                &weeks,
                "nuc",
                RemotePolicy {
                    last: 0,
                    daily: 0,
                    weekly: 2,
                    monthly: 0,
                },
                &tz,
            )
            .unwrap(),
            ["20261102T030000Z"]
        );

        // Last-only policy with zero GFS counts must not keep extra daily/weekly/monthly runs.
        assert_eq!(
            plan_remote_expiry(
                &months,
                "nuc",
                RemotePolicy {
                    last: 1,
                    daily: 0,
                    weekly: 0,
                    monthly: 0,
                },
                &tz,
            )
            .unwrap(),
            ["20260901T030000Z", "20261001T030000Z", "20261015T030000Z"]
        );

        // When keep_last == 0, unhealthy cutoff is the newest healthy run (so older failed expires).
        let mixed = vec![
            repo_run("20261101T030000Z", "nuc", RunHealth::Healthy),
            repo_run("20261102T030000Z", "nuc", RunHealth::Failed),
            repo_run("20261103T030000Z", "nuc", RunHealth::Healthy),
        ];
        assert_eq!(
            plan_remote_expiry(
                &mixed,
                "nuc",
                RemotePolicy {
                    last: 0,
                    daily: 2,
                    weekly: 0,
                    monthly: 0,
                },
                &tz,
            )
            .unwrap(),
            ["20261102T030000Z"]
        );

        // Strict `time > min` cutoff: with keep_local == 0, an unhealthy entry sharing
        // the newest healthy timestamp does not stay pinned.
        let same_ts = vec![
            repo_run("20261103T030000Z", "nuc", RunHealth::Healthy),
            repo_run("20261103T030000Z", "nuc", RunHealth::Failed),
        ];
        let local = plan_local(&same_ts, "nuc", 0, &BTreeSet::new());
        assert_eq!(local.expire, ["20261103T030000Z"]);
    }

    #[test]
    fn remote_planning_ignores_other_hosts_bad_timestamps_and_already_remote_unverified() {
        let tz = TimeZone::UTC;
        let policy = RemotePolicy {
            last: 2,
            daily: 0,
            weekly: 0,
            monthly: 0,
        };
        let local = vec![
            repo_run("20261201T030000Z", "nuc", RunHealth::Healthy),
            repo_run("20261202T030000Z", "nuc", RunHealth::Unverified),
            repo_run("20261203T030000Z", "other", RunHealth::Unverified),
            repo_run("not-a-timestamp", "nuc", RunHealth::Unverified),
            repo_run("not-a-timestamp", "nuc", RunHealth::Healthy),
        ];
        let confirmed_remote = vec![
            // Same timestamp on another host must NOT mark nuc's run as confirmed.
            repo_run("20261201T030000Z", "other", RunHealth::Healthy),
            // Already confirmed on remote for nuc -> unverified local copy need not be protected.
            repo_run("20261202T030000Z", "nuc", RunHealth::Healthy),
            repo_run("not-a-timestamp", "nuc", RunHealth::Healthy),
        ];
        let sync = plan_remote_uploads(&local, &confirmed_remote, "nuc", policy, &tz).unwrap();
        assert_eq!(sync.uploads, ["20261201T030000Z"]);
        assert_eq!(
            sync.protected_local,
            BTreeSet::from(["20261201T030000Z".to_owned()])
        );

        let expired = plan_remote_expiry(&confirmed_remote, "nuc", policy, &tz).unwrap();
        assert!(expired.is_empty(), "{expired:?}");

        // Healthy runs outside the remote window and incomplete runs must NOT be added to
        // protected_local, while unconfirmed Unverified local runs MUST be protected.
        let one_policy = RemotePolicy {
            last: 1,
            daily: 0,
            weekly: 0,
            monthly: 0,
        };
        let local_mixed = vec![
            repo_run("20261201T030000Z", "nuc", RunHealth::Healthy),
            repo_run("20261202T030000Z", "nuc", RunHealth::Incomplete),
            repo_run("20261203T030000Z", "nuc", RunHealth::Unverified),
            repo_run("20261204T030000Z", "nuc", RunHealth::Healthy),
        ];
        let remote_newest = vec![repo_run("20261204T030000Z", "nuc", RunHealth::Healthy)];
        let mixed_plan =
            plan_remote_uploads(&local_mixed, &remote_newest, "nuc", one_policy, &tz).unwrap();
        assert_eq!(
            (mixed_plan.uploads, mixed_plan.protected_local),
            (
                Vec::<String>::new(),
                BTreeSet::from(["20261203T030000Z".to_owned()])
            )
        );

        // When daily/weekly/monthly are all 0, GFS calendar parsing is skipped completely.
        let syntactic_only = vec![repo_run("20269999T000000Z", "nuc", RunHealth::Healthy)];
        assert_eq!(
            plan_remote_expiry(&syntactic_only, "nuc", one_policy, &tz).unwrap(),
            Vec::<String>::new()
        );
    }
}

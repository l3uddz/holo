use std::collections::{BTreeMap, BTreeSet};

use crate::manifest::is_timestamp;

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
    /// Runs that failed their check before the upload in this pass.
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
}

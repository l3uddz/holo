//! Automatic periodic repository verification (`restic check --retry-lock 30s`)
//! executed inside `holo backup create --scheduled` after backup and
//! maintenance succeed cleanly.

use anyhow::{Context as _, Result};
use holo_config::{Config, Key};
use holo_log::{done, step};
use jiff::civil::Date;
use tracing::{debug, warn};

use crate::notify::{Summary, VerifyScope};
use crate::repo::RepoTarget;
use crate::restic::{self, Restic};
use crate::retention;
use crate::run::state::{self, VerifyState};
use crate::signals::{Cancelled, Interrupt};

/// Configured pack-data verification mode from `backup_verify_data`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VerifyData {
    Off,
    All,
    Rotate(u16),
    Subset(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CheckPlan {
    read_data: bool,
    subset: Option<String>,
    mode_label: String,
    next_state: VerifyState,
}

/// Inputs for running scheduled verification on active repositories.
pub(crate) struct VerifyParams<'a> {
    pub config: &'a Config,
    pub restic: &'a Restic,
    pub host: &'a str,
    pub run_time: &'a str,
    pub local_target: Option<&'a RepoTarget>,
    pub remote_target: Option<&'a RepoTarget>,
    pub interrupt: &'a Interrupt,
}

/// Parses `backup_verify_days` (`0..=365`, default `7`).
pub(crate) fn verify_days(config: &Config) -> Result<u16> {
    let raw = config.get(Key::BackupVerifyDays).unwrap_or("7");
    Key::BackupVerifyDays.validate(raw)?;
    raw.parse()
        .with_context(|| format!("read {}", Key::BackupVerifyDays.name()))
}

/// Parses `backup_verify_data` (default `rotate/20`).
pub(crate) fn verify_data(config: &Config) -> Result<VerifyData> {
    let raw = config.get(Key::BackupVerifyData).unwrap_or("rotate/20");
    Key::BackupVerifyData.validate(raw)?;
    if raw == "off" {
        return Ok(VerifyData::Off);
    }
    if raw == "all" {
        return Ok(VerifyData::All);
    }
    if let Some(rest) = raw.strip_prefix("rotate/") {
        let total = rest
            .parse::<u16>()
            .with_context(|| format!("read {}", Key::BackupVerifyData.name()))?;
        return Ok(VerifyData::Rotate(total));
    }
    Ok(VerifyData::Subset(raw.to_owned()))
}

/// Validates scheduled verification settings upfront. Only loads `timezone`
/// and checks `backup-state.toml` when `backup_verify_days >= 1`.
pub(crate) fn validate_scheduled_policy(config: &Config) -> Result<()> {
    let days = verify_days(config)?;
    let _ = verify_data(config)?;
    if days >= 1 {
        let _ = retention::load_timezone(config.get(Key::Timezone))?;
        state::check_state_path(config)?;
    }
    Ok(())
}

/// Runs periodic verification on each due active repository after a clean
/// scheduled backup and maintenance. Returns `Ok(true)` if any check failed,
/// `Ok(false)` if every check passed or was skipped, or `Err(Interrupted)` via
/// `interrupt.finish_verify` if cancelled by a signal.
pub(crate) fn run_scheduled(
    params: &VerifyParams<'_>,
    mut summary: Option<&mut Summary>,
) -> Result<bool> {
    let days = verify_days(params.config)?;
    if days == 0 {
        return Ok(false);
    }
    let mode = verify_data(params.config)?;
    let tz = retention::load_timezone(params.config.get(Key::Timezone))?;
    let run_date = tz
        .to_datetime(retention::parse_run_timestamp(params.run_time)?)
        .date();
    let runner = VerifyRun {
        params,
        run_date,
        days,
        mode: &mode,
    };

    let targets: Vec<(VerifyScope, &RepoTarget)> = [
        params.local_target.map(|t| (VerifyScope::Local, t)),
        params.remote_target.map(|t| (VerifyScope::Remote, t)),
    ]
    .into_iter()
    .flatten()
    .collect();

    let mut any_failed = false;
    for (scope, target) in targets {
        if params.interrupt.cancelled() {
            return interrupt_verify(params.interrupt, summary, Cancelled.into());
        }
        match runner.verify_one_repo(scope, target, summary.as_deref_mut()) {
            Ok(failed) => any_failed |= failed,
            Err(err) => return interrupt_verify(params.interrupt, summary, err),
        }
    }
    Ok(any_failed)
}

fn interrupt_verify(
    interrupt: &Interrupt,
    summary: Option<&mut Summary>,
    err: anyhow::Error,
) -> Result<bool> {
    if let Some(sum) = summary {
        sum.verify_interrupted = true;
    }
    interrupt.finish_verify(Err(err))
}

struct VerifyRun<'a> {
    params: &'a VerifyParams<'a>,
    run_date: Date,
    days: u16,
    mode: &'a VerifyData,
}

impl VerifyRun<'_> {
    fn verify_one_repo(
        &self,
        scope: VerifyScope,
        target: &RepoTarget,
        mut summary: Option<&mut Summary>,
    ) -> Result<bool> {
        let is_remote = scope == VerifyScope::Remote;
        let scope_name = scope.as_str();
        let repo_arg = target.restic_arg();
        let Some(repo_id) = self.read_repo_id(scope, &repo_arg, summary.as_deref_mut())? else {
            return Ok(true);
        };
        let stored = state::read_verify(self.params.config, self.params.host, is_remote);
        if !is_due(stored.as_ref(), &repo_id, self.run_date, self.days) {
            debug!(
                "skipping scheduled {scope_name} verification: within {}-day interval",
                self.days
            );
            return Ok(false);
        }
        let plan = plan_check(stored.as_ref(), &repo_id, self.run_date, self.mode);
        step!(
            "verifying {scope_name} backup repository ({})",
            plan.mode_label
        );
        let check_res = self.params.restic.check(
            self.params.config,
            &repo_arg,
            plan.read_data,
            plan.subset.as_deref(),
            self.params.interrupt,
        );
        self.record_check_outcome(scope, &plan, check_res, summary)
    }

    fn read_repo_id(
        &self,
        scope: VerifyScope,
        repo_arg: &str,
        summary: Option<&mut Summary>,
    ) -> Result<Option<String>> {
        let res = self.params.restic.repo_config(
            self.params.config,
            repo_arg,
            Some(self.params.interrupt),
        );
        self.classify_repo_config(scope, res, summary)
    }

    fn classify_repo_config(
        &self,
        scope: VerifyScope,
        result: Result<Option<restic::RepoConfig>>,
        summary: Option<&mut Summary>,
    ) -> Result<Option<String>> {
        match result {
            Ok(Some(cfg)) if !cfg.id.is_empty() => Ok(Some(cfg.id)),
            Ok(None) => {
                self.record_id_failure(scope, "repository does not exist", summary);
                Ok(None)
            }
            Ok(Some(_)) => {
                self.record_id_failure(scope, "repository config is missing an ID", summary);
                Ok(None)
            }
            Err(err) if err.is::<Cancelled>() || self.params.interrupt.cancelled() => Err(err),
            Err(err) => {
                let msg = restic::sanitize(
                    self.params.config,
                    None,
                    self.params.restic.password(),
                    &format!("{err:#}"),
                );
                self.record_id_failure(scope, &msg, summary);
                Ok(None)
            }
        }
    }

    fn record_id_failure(&self, scope: VerifyScope, reason: &str, summary: Option<&mut Summary>) {
        warn!(
            "{} backup repository verification failed: {reason}",
            scope.as_str()
        );
        if let Some(sum) = summary {
            sum.record_verify(scope, false, fallback_mode_label(self.mode));
        }
    }

    fn record_check_outcome(
        &self,
        scope: VerifyScope,
        plan: &CheckPlan,
        result: Result<()>,
        summary: Option<&mut Summary>,
    ) -> Result<bool> {
        let scope_name = scope.as_str();
        match result {
            Ok(()) => {
                if self.params.interrupt.cancelled() {
                    return Err(Cancelled.into());
                }
                state::save_verify(
                    self.params.config,
                    self.params.host,
                    scope == VerifyScope::Remote,
                    plan.next_state.clone(),
                );
                done!(
                    "{scope_name} backup repository passed verification ({})",
                    plan.mode_label
                );
                if let Some(sum) = summary {
                    sum.record_verify(scope, true, plan.mode_label.clone());
                }
                Ok(false)
            }
            Err(err) if err.is::<Cancelled>() || self.params.interrupt.cancelled() => Err(err),
            Err(err) => {
                let msg = restic::sanitize(
                    self.params.config,
                    None,
                    self.params.restic.password(),
                    &format!("{err:#}"),
                );
                warn!(
                    "{scope_name} backup repository failed verification ({}): {msg}",
                    plan.mode_label
                );
                if let Some(sum) = summary {
                    sum.record_verify(scope, false, plan.mode_label.clone());
                }
                Ok(true)
            }
        }
    }
}

fn fallback_mode_label(mode: &VerifyData) -> String {
    match mode {
        VerifyData::Off => "structure only".to_owned(),
        VerifyData::All => "all data".to_owned(),
        VerifyData::Rotate(total) => format!("rotate/{total}"),
        VerifyData::Subset(spec) => format!("{spec} data"),
    }
}

fn is_due(stored: Option<&VerifyState>, repo_id: &str, run_date: Date, interval_days: u16) -> bool {
    let Some(state) = stored else {
        return true;
    };
    if state.repo_id.as_deref() != Some(repo_id) {
        return true;
    }
    let Some(last) = state
        .last_date
        .as_deref()
        .and_then(|raw| raw.parse::<Date>().ok())
    else {
        return true;
    };
    let Ok(span) = run_date.since(last) else {
        return true;
    };
    let elapsed = span.get_days();
    elapsed >= i32::from(interval_days) || elapsed < -1
}

fn plan_check(
    stored: Option<&VerifyState>,
    repo_id: &str,
    run_date: Date,
    mode: &VerifyData,
) -> CheckPlan {
    let same_repo = stored.and_then(|s| s.repo_id.as_deref()) == Some(repo_id);
    match mode {
        VerifyData::Rotate(total) => {
            plan_rotating_check(stored, same_repo, repo_id, run_date, *total)
        }
        VerifyData::Off => CheckPlan {
            read_data: false,
            subset: None,
            mode_label: "structure only".to_owned(),
            next_state: non_rotating_state(stored, same_repo, repo_id, run_date),
        },
        VerifyData::All => CheckPlan {
            read_data: true,
            subset: None,
            mode_label: "all data".to_owned(),
            next_state: non_rotating_state(stored, same_repo, repo_id, run_date),
        },
        VerifyData::Subset(spec) => CheckPlan {
            read_data: false,
            subset: Some(spec.clone()),
            mode_label: format!("{spec} data"),
            next_state: non_rotating_state(stored, same_repo, repo_id, run_date),
        },
    }
}

fn plan_rotating_check(
    stored: Option<&VerifyState>,
    same_repo: bool,
    repo_id: &str,
    run_date: Date,
    total: u16,
) -> CheckPlan {
    let slice = stored
        .filter(|s| same_repo && s.slice_total == Some(total))
        .and_then(|s| s.next_slice)
        .filter(|&n| (1..=total).contains(&n))
        .unwrap_or(1);
    let next = if slice >= total { 1 } else { slice + 1 };
    CheckPlan {
        read_data: false,
        subset: Some(format!("{slice}/{total}")),
        mode_label: format!("slice {slice}/{total}"),
        next_state: VerifyState {
            repo_id: Some(repo_id.to_owned()),
            last_date: Some(run_date.to_string()),
            next_slice: Some(next),
            slice_total: Some(total),
        },
    }
}

fn non_rotating_state(
    stored: Option<&VerifyState>,
    same_repo: bool,
    repo_id: &str,
    run_date: Date,
) -> VerifyState {
    let (next_slice, slice_total) = if same_repo {
        stored.map_or((None, None), |s| (s.next_slice, s.slice_total))
    } else {
        (None, None)
    };
    VerifyState {
        repo_id: Some(repo_id.to_owned()),
        last_date: Some(run_date.to_string()),
        next_slice,
        slice_total,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(
        repo_id: Option<&str>,
        date: Option<&str>,
        next: Option<u16>,
        total: Option<u16>,
    ) -> VerifyState {
        VerifyState {
            repo_id: repo_id.map(str::to_owned),
            last_date: date.map(str::to_owned),
            next_slice: next,
            slice_total: total,
        }
    }

    #[test]
    fn due_check_handles_interval_jitter_repo_id_and_future_dates() {
        let d = |s: &str| s.parse::<Date>().unwrap();
        let rec = state(Some("repo-a"), Some("2026-12-19"), Some(2), Some(20));
        let bad_date = state(Some("repo-a"), Some("not-a-date"), Some(2), Some(20));

        for (stored, repo_id, date, expected) in [
            (None, "repo-a", "2026-12-19", true),
            (Some(&rec), "repo-b", "2026-12-20", true),
            (Some(&rec), "repo-a", "2026-12-22", false),
            (Some(&rec), "repo-a", "2026-12-25", false),
            (Some(&rec), "repo-a", "2026-12-26", true),
            // 1-day step back (timezone shift) is tolerated; >1 day ahead self-heals.
            (Some(&rec), "repo-a", "2026-12-18", false),
            (Some(&rec), "repo-a", "2026-12-17", true),
            (Some(&rec), "repo-a", "2026-12-09", true),
            (Some(&bad_date), "repo-a", "2026-12-20", true),
        ] {
            assert_eq!(
                is_due(stored, repo_id, d(date), 7),
                expected,
                "{repo_id}@{date}"
            );
        }
    }

    proptest::proptest! {
        #[test]
        fn proptest_rotating_verification_checks_every_slice_before_wrapping(total in 2u16..=256) {
            let date = "2026-01-01".parse::<Date>().unwrap();
            let mode = VerifyData::Rotate(total);
            let mut previous = None;
            for slice in (1..=total).chain([1]) {
                let check = plan_check(previous.as_ref(), "repo", date, &mode);
                assert_eq!(check.subset, Some(format!("{slice}/{total}")));
                assert!(!check.read_data);
                previous = Some(check.next_state);
            }
        }
    }

    #[test]
    fn rotating_plan_advances_wraps_and_resets_on_total_invalid_or_repo_change() {
        let run_date = "2026-12-26".parse::<Date>().unwrap();
        let cases = [
            (None, "repo-a", 20, "1/20", "slice 1/20", 2),
            (
                Some(state(
                    Some("repo-a"),
                    Some("2026-12-19"),
                    Some(20),
                    Some(20),
                )),
                "repo-a",
                20,
                "20/20",
                "slice 20/20",
                1,
            ),
            (
                Some(state(Some("repo-a"), Some("2026-12-19"), Some(7), Some(20))),
                "repo-a",
                12,
                "1/12",
                "slice 1/12",
                2,
            ),
            (
                Some(state(Some("repo-a"), Some("2026-12-19"), Some(0), Some(20))),
                "repo-a",
                20,
                "1/20",
                "slice 1/20",
                2,
            ),
            (
                Some(state(Some("repo-a"), Some("2026-12-19"), Some(7), Some(20))),
                "repo-b",
                20,
                "1/20",
                "slice 1/20",
                2,
            ),
        ];
        for (stored, repo_id, total, subset, label, next_slice) in cases {
            let plan = plan_check(
                stored.as_ref(),
                repo_id,
                run_date,
                &VerifyData::Rotate(total),
            );
            assert_eq!(plan.subset.as_deref(), Some(subset));
            assert_eq!(plan.mode_label, label);
            assert_eq!(
                plan.next_state,
                state(
                    Some(repo_id),
                    Some("2026-12-26"),
                    Some(next_slice),
                    Some(total)
                )
            );
        }
    }

    #[test]
    fn non_rotating_modes_map_flags_and_preserve_slices_for_same_repo() {
        let run_date = "2026-12-26".parse::<Date>().unwrap();
        let prev = state(Some("repo-a"), Some("2026-12-19"), Some(4), Some(20));

        let cases = [
            (
                "repo-a",
                VerifyData::Off,
                false,
                None,
                "structure only",
                Some(4),
                Some(20),
            ),
            (
                "repo-a",
                VerifyData::All,
                true,
                None,
                "all data",
                Some(4),
                Some(20),
            ),
            (
                "repo-a",
                VerifyData::Subset("5%".to_owned()),
                false,
                Some("5%"),
                "5% data",
                Some(4),
                Some(20),
            ),
            (
                "repo-b",
                VerifyData::Subset("500M".to_owned()),
                false,
                Some("500M"),
                "500M data",
                None,
                None,
            ),
        ];
        for (repo_id, mode, read_data, subset, label, next, total) in cases {
            let plan = plan_check(Some(&prev), repo_id, run_date, &mode);
            assert_eq!(
                (plan.read_data, plan.subset.as_deref()),
                (read_data, subset)
            );
            assert_eq!(plan.mode_label, label);
            assert_eq!(
                plan.next_state,
                state(Some(repo_id), Some("2026-12-26"), next, total)
            );
        }
    }

    #[test]
    fn validate_scheduled_policy_skips_timezone_when_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let disabled = Config::load_from(dir.path().join("c1.toml"), |name| match name {
            "HOLO_BACKUP_VERIFY_DAYS" => Some("0".to_owned()),
            "HOLO_TIMEZONE" => Some("Mars/Base".to_owned()),
            _ => None,
        })
        .unwrap();
        assert!(validate_scheduled_policy(&disabled).is_ok());

        let enabled = Config::load_from(dir.path().join("c2.toml"), |name| match name {
            "HOLO_BACKUP_VERIFY_DAYS" => Some("7".to_owned()),
            "HOLO_TIMEZONE" => Some("Mars/Base".to_owned()),
            _ => None,
        })
        .unwrap();
        assert!(validate_scheduled_policy(&enabled).is_err());
    }

    #[test]
    fn verify_data_and_fallback_mode_labels_map_all_variants() {
        let dir = tempfile::tempdir().unwrap();
        for (raw, expected_mode, expected_label) in [
            ("off", VerifyData::Off, "structure only"),
            ("all", VerifyData::All, "all data"),
            ("rotate/15", VerifyData::Rotate(15), "rotate/15"),
            ("5%", VerifyData::Subset("5%".into()), "5% data"),
        ] {
            let cfg = Config::load_from(dir.path().join("c.toml"), |name| {
                (name == "HOLO_BACKUP_VERIFY_DATA").then(|| raw.to_owned())
            })
            .unwrap();
            let parsed = verify_data(&cfg).unwrap();
            assert_eq!(parsed, expected_mode);
            assert_eq!(fallback_mode_label(&parsed), expected_label);
        }
    }

    #[test]
    fn run_scheduled_verifies_repos_records_failures_and_respects_cancellation() {
        const PROBE_ENV: &str = "HOLO_TEST_VERIFY_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let tmp = crate::test_support::clean_tempdir();
            run_verify_probe(&tmp.path().canonicalize().unwrap());
            return;
        }

        let exe = std::env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        let fake_restic = bin_root.join("restic");
        crate::test_support::write_exec_script(
            &fake_restic,
            r#"#!/bin/sh
if [ "$1" = "version" ]; then printf 'restic 0.18.0\n'; exit 0; fi
repo=""
prev=""
cmd=""
for a in "$@"; do
  if [ "$prev" = "-r" ]; then repo="$a"; fi
  case "$a" in
    cat|check) cmd="$a" ;;
  esac
  prev="$a"
done
base="${repo##*/}"
base="${base##*:}"
case "$cmd:$base" in
  cat:ok-local|cat:ok-remote) printf '{"version":2,"id":"id-ok"}\n'; exit 0 ;;
  cat:failcheck-local) printf '{"version":2,"id":"id-fail"}\n'; exit 0 ;;
  cat:emptyid-repo) printf '{"version":2,"id":""}\n'; exit 0 ;;
  cat:missing-repo) printf 'Is there a repository at the following location?\n' >&2; exit 10 ;;
  cat:boom-repo) printf 'cat boom pw-secret\n' >&2; exit 1 ;;
  check:ok-local|check:ok-remote) exit 0 ;;
  check:failcheck-local) printf 'check failed\n' >&2; exit 1 ;;
esac
exit 1
"#,
        );

        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "run::verify::tests::run_scheduled_verifies_repos_records_failures_and_respects_cancellation",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", &bin_root)
            .env("RESTIC_PASSWORD", "pw-secret")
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

    fn run_verify_probe(root: &std::path::Path) {
        use crate::repo::RepoTarget;

        let cfg = Config::load_from(root.join("config.toml"), |name| match name {
            "HOLO_BACKUP_VERIFY_DAYS" => Some("7".to_owned()),
            "HOLO_BACKUP_VERIFY_DATA" => Some("rotate/10".to_owned()),
            _ => None,
        })
        .unwrap();
        let disabled = Config::load_from(root.join("off.toml"), |name| {
            (name == "HOLO_BACKUP_VERIFY_DAYS").then(|| "0".to_owned())
        })
        .unwrap();
        let restic = Restic::prepare(&cfg, root.join("cache"), None, None).unwrap();
        let interrupt = Interrupt::new(&cfg).unwrap();

        let ok_local = RepoTarget::Local(root.join("ok-local"));
        let ok_remote = RepoTarget::Remote {
            url: "rclone:r2:ok-remote".into(),
            rclone_path: "r2:ok-remote".into(),
        };
        let fail_local = RepoTarget::Local(root.join("failcheck-local"));

        assert!(!run_once(
            &disabled,
            &restic,
            "box1",
            "20261220T030000Z",
            Some(&fail_local),
            None,
            &interrupt,
        ));
        assert!(!run_once(
            &cfg,
            &restic,
            "box1",
            "20261220T030000Z",
            Some(&ok_local),
            Some(&ok_remote),
            &interrupt,
        ));
        assert_eq!(
            state::read_verify(&cfg, "box1", false).unwrap().next_slice,
            Some(2)
        );
        assert_eq!(
            state::read_verify(&cfg, "box1", true).unwrap().next_slice,
            Some(2)
        );
        assert!(!run_once(
            &cfg,
            &restic,
            "box1",
            "20261221T030000Z",
            Some(&ok_local),
            None,
            &interrupt,
        ));
        assert_eq!(
            state::read_verify(&cfg, "box1", false).unwrap().next_slice,
            Some(2)
        );
        verify_failure_and_cancel_paths(
            root,
            &cfg,
            &restic,
            &ok_local,
            &fail_local,
            &ok_remote,
            &interrupt,
        );
    }

    fn run_once(
        config: &Config,
        restic: &Restic,
        host: &str,
        run_time: &str,
        local_target: Option<&RepoTarget>,
        remote_target: Option<&RepoTarget>,
        interrupt: &Interrupt,
    ) -> bool {
        run_scheduled(
            &VerifyParams {
                config,
                restic,
                host,
                run_time,
                local_target,
                remote_target,
                interrupt,
            },
            None,
        )
        .unwrap()
    }

    fn verify_failure_and_cancel_paths(
        root: &std::path::Path,
        cfg: &Config,
        restic: &Restic,
        ok_local: &RepoTarget,
        fail_local: &RepoTarget,
        ok_remote: &RepoTarget,
        interrupt: &Interrupt,
    ) {
        assert!(run_once(
            cfg,
            restic,
            "box2",
            "20261220T030000Z",
            Some(fail_local),
            Some(ok_remote),
            interrupt,
        ));
        for bad in ["emptyid-repo", "missing-repo", "boom-repo"] {
            let target = RepoTarget::Local(root.join(bad));
            assert!(
                run_once(
                    cfg,
                    restic,
                    "box3",
                    "20261220T030000Z",
                    Some(&target),
                    None,
                    interrupt
                ),
                "{bad} must report verification failure"
            );
        }

        let runner = VerifyRun {
            params: &VerifyParams {
                config: cfg,
                restic,
                host: "box3",
                run_time: "20261220T030000Z",
                local_target: Some(ok_local),
                remote_target: None,
                interrupt,
            },
            run_date: "2026-12-20".parse().unwrap(),
            days: 7,
            mode: &VerifyData::Off,
        };
        assert_read_repo_id_and_classify_paths(root, cfg, restic, ok_local, &runner, interrupt);

        let plan = plan_check(None, "id-ok", runner.run_date, runner.mode);
        assert!(
            runner
                .record_check_outcome(VerifyScope::Local, &plan, Err(Cancelled.into()), None)
                .unwrap_err()
                .is::<Cancelled>()
        );
        assert!(
            interrupt_verify(interrupt, None, Cancelled.into())
                .unwrap_err()
                .is::<Cancelled>()
        );
    }

    fn assert_read_repo_id_and_classify_paths(
        root: &std::path::Path,
        cfg: &Config,
        restic: &Restic,
        ok_local: &RepoTarget,
        runner: &VerifyRun<'_>,
        _interrupt: &Interrupt,
    ) {
        assert_eq!(
            runner
                .read_repo_id(VerifyScope::Local, &ok_local.restic_arg(), None)
                .unwrap()
                .as_deref(),
            Some("id-ok")
        );
        for (bad, expected_log) in [
            ("emptyid-repo", "repository config is missing an ID"),
            ("missing-repo", "repository does not exist"),
            ("boom-repo", "cat boom ********"),
        ] {
            let mut sum = Summary::for_test("20261220T030000Z");
            let arg = RepoTarget::Local(root.join(bad)).restic_arg();
            let (id, logs) = crate::test_support::capture_logs(|| {
                runner
                    .read_repo_id(VerifyScope::Local, &arg, Some(&mut sum))
                    .unwrap()
            });
            assert_eq!(id, None, "{bad}");
            assert!(
                logs.contains(expected_log) && !logs.contains("pw-secret"),
                "{bad}: {logs}"
            );
            assert_eq!(
                sum.verify_outcomes_for_test(),
                [(VerifyScope::Local, false, "structure only")],
                "{bad}"
            );
        }

        assert!(
            runner
                .classify_repo_config(VerifyScope::Local, Err(Cancelled.into()), None)
                .unwrap_err()
                .is::<Cancelled>()
        );
        let cancelled_int = Interrupt::new(cfg).unwrap();
        cancelled_int.cancel_for_test();
        let cancelled_runner = VerifyRun {
            params: &VerifyParams {
                config: cfg,
                restic,
                host: "box3",
                run_time: "20261220T030000Z",
                local_target: Some(ok_local),
                remote_target: None,
                interrupt: &cancelled_int,
            },
            run_date: runner.run_date,
            days: 7,
            mode: &VerifyData::Off,
        };
        assert!(
            cancelled_runner
                .classify_repo_config(VerifyScope::Local, Err(anyhow::anyhow!("transient")), None)
                .is_err()
        );
    }
}

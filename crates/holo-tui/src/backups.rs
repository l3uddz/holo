use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Result;
use holo_backup::overview::{
    LocalRun, LocalRunState, RemoteList, RemoteRun, remote_location, remote_runs_cancellable,
};
use holo_config::Config;
use holo_sys::process::CancelHandle;
use ratatui::widgets::TableState;
use tracing::subscriber::{NoSubscriber, set_default};

use crate::action::BackupTarget;
use crate::app::clamp;
use crate::refresh::BackupFacts;

const REMOTE_MAX_AGE: Duration = Duration::from_mins(5);

type ListRemote = dyn Fn(&CancelHandle) -> RemoteOutcome + Send + Sync;

#[derive(Clone, Debug, PartialEq, Eq)]
enum QueriedLocation {
    /// Exact `remote_location(&config)` queried (`None` = `backup_remote` unset).
    Known(Option<String>),
    /// Queried location could not be determined (e.g. `Config::load()` failed).
    Unknown,
}

struct RemoteOutcome {
    location: QueriedLocation,
    list: Result<Option<RemoteList>, String>,
}

struct RemoteJob {
    receive: Receiver<RemoteReport>,
    cancel: CancelHandle,
    worker: Option<JoinHandle<()>>,
}

pub(crate) struct Backups {
    pub(crate) facts: Option<BackupFacts>,
    pub(crate) last_remote: Option<RemoteReport>,
    pub(crate) rows: Vec<RunRow>,
    pub(crate) selection: TableState,
    list_remote: Arc<ListRemote>,
    remote_job: Option<RemoteJob>,
    rerun: bool,
    stale: bool,
}

pub(crate) struct RemoteReport {
    pub(crate) at: Instant,
    location: QueriedLocation,
    pub(crate) list: Result<Option<RemoteList>, String>,
}

impl RemoteReport {
    fn new(location: QueriedLocation, list: Result<Option<RemoteList>, String>) -> Self {
        Self {
            at: Instant::now(),
            location,
            list,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(list: Result<Option<RemoteList>, String>) -> Self {
        Self::new(QueriedLocation::Unknown, list)
    }
}

impl Default for Backups {
    fn default() -> Self {
        Self::with_outcome(|cancel| match Config::load() {
            Ok(config) => {
                let location = QueriedLocation::Known(remote_location(&config));
                let list =
                    remote_runs_cancellable(&config, cancel).map_err(|err| format!("{err:#}"));
                RemoteOutcome { location, list }
            }
            Err(err) => RemoteOutcome {
                location: QueriedLocation::Unknown,
                list: Err(format!("{err:#}")),
            },
        })
    }
}

impl Backups {
    #[cfg(test)]
    pub(crate) fn new(
        list_remote: impl Fn() -> Result<Option<RemoteList>> + Send + Sync + 'static,
    ) -> Self {
        Self::with_cancel(move |_| list_remote())
    }

    #[cfg(test)]
    fn with_cancel(
        list_remote: impl Fn(&CancelHandle) -> Result<Option<RemoteList>> + Send + Sync + 'static,
    ) -> Self {
        Self::with_outcome(move |cancel| {
            let list = list_remote(cancel).map_err(|err| format!("{err:#}"));
            let location = match &list {
                Ok(Some(remote)) => QueriedLocation::Known(Some(remote.location.clone())),
                Ok(None) => QueriedLocation::Known(None),
                Err(_) => QueriedLocation::Unknown,
            };
            RemoteOutcome { location, list }
        })
    }

    fn with_outcome(
        list_remote: impl Fn(&CancelHandle) -> RemoteOutcome + Send + Sync + 'static,
    ) -> Self {
        Self {
            facts: None,
            last_remote: None,
            rows: Vec::new(),
            selection: TableState::default(),
            list_remote: Arc::new(list_remote),
            remote_job: None,
            rerun: false,
            stale: false,
        }
    }

    /// Cancels and reaps any in-flight remote listing subprocess before exit
    /// or `exec`.
    pub(crate) fn stop(&mut self) {
        self.rerun = false;
        if let Some(mut job) = self.remote_job.take() {
            job.cancel.cancel();
            drop(job.receive);
            if let Some(worker) = job.worker.take() {
                let _ = worker.join();
            }
        }
    }

    pub(crate) fn refresh(&mut self, facts: BackupFacts, filter: Option<&str>, showing: bool) {
        let prev_changed = self
            .facts
            .as_ref()
            .is_some_and(|prev| prev.remote_location != facts.remote_location);
        let report_mismatched = self.last_remote.as_ref().is_some_and(|report| {
            !report_matches_location(report, facts.remote_location.as_deref())
        });
        self.facts = Some(facts);
        if prev_changed || report_mismatched {
            // Discard cached and in-flight remote runs from another host or
            // backup_remote so they can never merge with the active host's runs.
            self.stop();
            self.last_remote = None;
            self.rebuild_rows(filter);
            if showing {
                self.request_remote();
            } else {
                self.stale = true;
            }
        } else {
            self.rebuild_rows(filter);
            if showing && self.stale && !self.listing() {
                self.request_remote();
            }
        }
    }

    pub(crate) fn target_for_run(&self, remote: bool) -> BackupTarget {
        if remote {
            let location = self
                .last_remote
                .as_ref()
                .and_then(|report| report.list.as_ref().ok()?.as_ref())
                .map(|list| list.location.clone())
                .or_else(|| {
                    self.facts
                        .as_ref()
                        .and_then(|facts| facts.remote_location.clone())
                });
            BackupTarget::Remote(location)
        } else {
            BackupTarget::Local {
                folder: self.facts.as_ref().and_then(|facts| facts.folder.clone()),
                host: self.facts.as_ref().and_then(|facts| facts.host.clone()),
            }
        }
    }

    pub(crate) fn target_matches(&self, target: &BackupTarget) -> bool {
        match target {
            BackupTarget::Remote(expected) => {
                let facts_ok = self
                    .facts
                    .as_ref()
                    .is_none_or(|facts| facts.remote_location == *expected);
                let report_ok = self
                    .last_remote
                    .as_ref()
                    .is_none_or(|report| report_matches_location(report, expected.as_deref()));
                facts_ok && report_ok
            }
            BackupTarget::Local { folder, host } => self.facts.as_ref().is_none_or(|facts| {
                facts.local_enabled && facts.folder == *folder && facts.host == *host
            }),
        }
    }

    pub(crate) fn visible_rows<'a>(&'a self, filter: Option<&str>) -> Vec<&'a RunRow> {
        let Some(query) = filter.filter(|query| !query.is_empty()) else {
            return self.rows.iter().collect();
        };
        let needle = query.to_lowercase();
        self.rows
            .iter()
            .filter(|row| row.matches_lower(&needle))
            .collect()
    }

    pub(crate) fn selected_with(&self, filter: Option<&str>) -> Option<&RunRow> {
        let index = self.selection.selected()?;
        self.visible_rows(filter).get(index).copied()
    }

    pub(crate) fn reselect_for_filter(
        &mut self,
        previous_name: Option<&str>,
        filter: Option<&str>,
    ) {
        let visible = self.visible_rows(filter);
        let next = previous_name
            .and_then(|name| visible.iter().position(|row| row.name == name))
            .or_else(|| clamp(self.selection.selected(), visible.len()));
        self.selection.select(next);
    }

    /// A command may have changed the remote. List it now while the view
    /// shows, or when the view opens next, so other commands cost no
    /// `rclone` call.
    pub(crate) fn after_command(&mut self, showing: bool) {
        if showing {
            self.request_remote();
        } else {
            self.stale = true;
        }
    }

    pub(crate) fn open(&mut self, now: Instant) {
        let due = self.stale
            || self.last_remote.as_ref().is_none_or(|last| {
                !matches!(&last.list, Ok(Some(_)))
                    || now.saturating_duration_since(last.at) > REMOTE_MAX_AGE
            });
        if due {
            self.request_remote();
        }
    }

    pub(crate) fn request_remote(&mut self) {
        if self.listing() {
            self.rerun = true;
            return;
        }
        self.stale = false;
        let (send, receive) = mpsc::channel();
        let list = Arc::clone(&self.list_remote);
        let cancel = CancelHandle::new();
        let worker_cancel = cancel.clone();
        let started = thread::Builder::new()
            .name("holo-tui-remote".into())
            .spawn(move || {
                let _quiet = set_default(NoSubscriber::default());
                let outcome = list(&worker_cancel);
                let _ = send.send(RemoteReport::new(outcome.location, outcome.list));
            });
        match started {
            Ok(worker) => {
                self.remote_job = Some(RemoteJob {
                    receive,
                    cancel,
                    worker: Some(worker),
                });
            }
            Err(err) => {
                let _ = self.finish_remote(
                    RemoteReport::new(
                        QueriedLocation::Unknown,
                        Err(format!("start the remote listing: {err}")),
                    ),
                    None,
                    false,
                );
            }
        }
    }

    pub(crate) const fn listing(&self) -> bool {
        self.remote_job.is_some()
    }

    /// Polls any in-flight remote listing. Returns `true` when the completed
    /// report belonged to a different host or remote location than the cached
    /// local facts, signalling the event loop to refresh facts while the
    /// Backups view is open.
    pub(crate) fn poll_remote_with(&mut self, filter: Option<&str>, showing: bool) -> bool {
        let Some(job) = &self.remote_job else {
            return false;
        };
        let report = match job.receive.try_recv() {
            Ok(report) => report,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => RemoteReport::new(
                QueriedLocation::Unknown,
                Err("remote listing stopped".into()),
            ),
        };
        self.finish_remote(report, filter, showing)
    }

    fn finish_remote(&mut self, report: RemoteReport, filter: Option<&str>, showing: bool) -> bool {
        if let Some(mut job) = self.remote_job.take()
            && let Some(worker) = job.worker.take()
        {
            let _ = worker.join();
        }
        let mismatched = self.facts.as_ref().is_some_and(|facts| {
            !report_matches_location(&report, facts.remote_location.as_deref())
        });
        if mismatched {
            // Do not re-list directly here: if the user switched back to the
            // Stacks view, cached facts stay on the old host and re-listing
            // would loop indefinitely. Mark stale so the next `refresh` or
            // `open` lists once facts match.
            self.last_remote = None;
            self.stale = true;
            self.rerun = false;
            self.rebuild_rows(filter);
            return true;
        }
        self.last_remote = Some(report);
        self.rebuild_rows(filter);
        if std::mem::take(&mut self.rerun) {
            if showing {
                self.request_remote();
            } else {
                self.stale = true;
            }
        }
        false
    }

    fn rebuild_rows(&mut self, filter: Option<&str>) {
        let name = self.selected_with(filter).map(|row| row.name.clone());
        let local = self
            .facts
            .as_ref()
            .filter(|facts| facts.local_enabled)
            .and_then(|facts| facts.local.as_deref().ok());
        let expected_location = self
            .facts
            .as_ref()
            .map(|facts| facts.remote_location.as_deref());
        let remote = self
            .last_remote
            .as_ref()
            .filter(|last| {
                expected_location.is_none_or(|expected| report_matches_location(last, expected))
            })
            .and_then(|last| last.list.as_ref().ok()?.as_ref())
            .map_or(&[][..], |list| list.runs.as_slice());
        self.rows = merge(local, remote);
        self.reselect_for_filter(name.as_deref(), filter);
    }
}

pub(crate) struct RunRow {
    pub(crate) name: String,
    pub(crate) state: String,
    pub(crate) apps: Option<usize>,
    pub(crate) bytes: u64,
    pub(crate) place: RunPlace,
    pub(crate) read: Result<(), &'static str>,
    pub(crate) read_remote: bool,
}

impl RunRow {
    fn matches_lower(&self, needle: &str) -> bool {
        self.name.to_lowercase().contains(needle)
            || self.state.to_lowercase().contains(needle)
            || self.place.label().contains(needle)
    }

    fn read_state(state: &LocalRunState) -> Result<(), &'static str> {
        match state {
            LocalRunState::Complete | LocalRunState::Failed(_) => Ok(()),
            LocalRunState::Incomplete => Err("This run is incomplete."),
            LocalRunState::Unreadable(_) => Err("This run cannot be read."),
        }
    }

    fn local(run: &LocalRun) -> Self {
        Self {
            name: run.name.clone(),
            state: run.state.to_string(),
            apps: Some(run.apps),
            bytes: run.bytes,
            place: RunPlace::Local,
            read: Self::read_state(&run.state),
            read_remote: false,
        }
    }

    fn remote(run: &RemoteRun) -> Self {
        Self {
            name: run.name.clone(),
            state: run.state.to_string(),
            apps: Some(run.apps),
            bytes: run.bytes,
            place: RunPlace::Remote,
            read: Self::read_state(&run.state),
            read_remote: true,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunPlace {
    Local,
    Remote,
    Both,
}

impl RunPlace {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Remote => "remote",
            Self::Both => "both",
        }
    }
}

fn report_matches_location(report: &RemoteReport, expected: Option<&str>) -> bool {
    match &report.list {
        Ok(Some(list)) => expected == Some(list.location.as_str()),
        Ok(None) => expected.is_none(),
        Err(_) => match &report.location {
            QueriedLocation::Known(loc) => loc.as_deref() == expected,
            QueriedLocation::Unknown => true,
        },
    }
}

fn merge(local: Option<&[LocalRun]>, remote: &[RemoteRun]) -> Vec<RunRow> {
    let local_runs = local.unwrap_or_default();
    let mut rows: BTreeMap<_, _> = local_runs
        .iter()
        .map(|run| (&run.name, RunRow::local(run)))
        .collect();
    for run in remote {
        rows.entry(&run.name)
            .and_modify(|row| {
                if run.is_published() {
                    row.place = RunPlace::Both;
                    if row.read.is_err() {
                        row.state = run.state.to_string();
                        row.apps = Some(run.apps);
                        row.bytes = run.bytes;
                        row.read = RunRow::read_state(&run.state);
                        row.read_remote = true;
                    }
                }
            })
            .or_insert_with(|| RunRow::remote(run));
    }
    rows.into_values().rev().collect()
}

impl Drop for Backups {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
impl Backups {
    pub(crate) fn wait_for_remote(&mut self) {
        self.wait_for_remote_with(true);
    }

    fn wait_for_remote_with(&mut self, showing: bool) {
        let report = self
            .remote_job
            .as_ref()
            .unwrap()
            .receive
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        let _ = self.finish_remote(report, None, showing);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use crate::app::{App, Effect};
    use crate::input;

    fn empty_remote() -> RemoteList {
        RemoteList {
            location: "example:backups/host".into(),
            runs: Vec::new(),
        }
    }

    proptest::proptest! {
        #[test]
        fn proptest_backup_list_shows_each_run_once_newest_first_and_prefers_local_reads(
            local_days in proptest::collection::btree_set(1..=28u8, 1..12),
            remote_days in proptest::collection::btree_set(1..=28u8, 1..12),
        ) {
            let name = |day: &u8| format!("202601{day:02}T030000Z");
            let local: Vec<_> = local_days
                .iter()
                .map(|day| LocalRun {
                    name: name(day),
                    state: LocalRunState::Complete,
                    apps: 2,
                    bytes: 1024,
                    modes: "snapshot".into(),
                })
                .collect();
            let remote: Vec<_> = remote_days
                .iter()
                .map(|day| RemoteRun {
                    name: name(day),
                    state: LocalRunState::Complete,
                    apps: 3,
                    bytes: 2048,
                })
                .collect();

            let rows = merge(Some(&local), &remote);
            let days = &local_days | &remote_days;
            assert_eq!(rows.len(), days.len());
            for (row, day) in rows.iter().zip(days.iter().rev()) {
                assert_eq!(row.name, name(day));
                let place = if !local_days.contains(day) {
                    "remote"
                } else if remote_days.contains(day) {
                    "both"
                } else {
                    "local"
                };
                assert_eq!(row.place.label(), place);
                assert_eq!(row.read_remote, place == "remote");
                assert_eq!(row.apps, Some(if place == "remote" { 3 } else { 2 }));
            }
        }
    }

    #[test]
    fn merges_local_and_remote_runs_preserving_states_and_app_counts() {
        let local = [
            LocalRun {
                name: "20261202T030000Z".into(),
                state: LocalRunState::Complete,
                apps: 2,
                bytes: 2048,
                modes: "snapshot".into(),
            },
            LocalRun {
                name: "20261201T030000Z".into(),
                state: LocalRunState::Failed(1),
                apps: 3,
                bytes: 4096,
                modes: "snapshot".into(),
            },
        ];
        let remote = [
            RemoteRun {
                name: "20261201T030000Z".into(),
                state: LocalRunState::Failed(1),
                apps: 3,
                bytes: 4096,
            },
            RemoteRun {
                name: "20261130T030000Z".into(),
                state: LocalRunState::Complete,
                apps: 2,
                bytes: 1024,
            },
            RemoteRun {
                name: "20261129T030000Z".into(),
                state: LocalRunState::Incomplete,
                apps: 1,
                bytes: 512,
            },
        ];
        let rows = merge(Some(&local), &remote);
        let summary: Vec<_> = rows
            .iter()
            .map(|r| {
                (
                    r.name.as_str(),
                    r.state.as_str(),
                    r.apps,
                    r.place.label(),
                    r.read,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("20261202T030000Z", "complete", Some(2), "local", Ok(())),
                ("20261201T030000Z", "failed: 1", Some(3), "both", Ok(())),
                ("20261130T030000Z", "complete", Some(2), "remote", Ok(())),
                (
                    "20261129T030000Z",
                    "incomplete",
                    Some(1),
                    "remote",
                    Err("This run is incomplete."),
                ),
            ]
        );
    }

    #[test]
    fn incomplete_local_with_published_remote_routes_reads_to_remote_and_rm_to_local() {
        use crate::menu::RunAction;

        let local = [LocalRun {
            name: "20261205T030000Z".into(),
            state: LocalRunState::Incomplete,
            apps: 1,
            bytes: 512,
            modes: "snapshot".into(),
        }];
        let remote = [RemoteRun {
            name: "20261205T030000Z".into(),
            state: LocalRunState::Complete,
            apps: 2,
            bytes: 4096,
        }];
        let rows = merge(Some(&local), &remote);
        let row = &rows[0];
        assert_eq!(
            (row.place.label(), row.state.as_str(), row.apps, row.bytes),
            ("both", "complete", Some(2), 4096)
        );
        let actual: Vec<Vec<String>> = [
            RunAction::Show,
            RunAction::Verify,
            RunAction::Restore,
            RunAction::Remove,
        ]
        .into_iter()
        .map(|a| {
            a.action(row, |remote| {
                if remote {
                    BackupTarget::Remote(Some("example:backups/host/repo".into()))
                } else {
                    BackupTarget::Local {
                        folder: Some("/srv/backups/repo".into()),
                        host: Some("host".into()),
                    }
                }
            })
            .unwrap()
            .args
        })
        .collect();
        assert_eq!(
            actual,
            vec![
                vec!["backup", "show", "--remote", "20261205T030000Z"],
                vec!["backup", "verify", "--remote"],
                vec!["restore", "--remote", "20261205T030000Z"],
                vec!["backup", "rm", "20261205T030000Z"],
            ]
        );
    }

    #[test]
    fn hostname_or_remote_change_discards_old_remote_rows_and_relists() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use holo_backup::overview::ScheduleStatus;

        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let mut backups = Backups::new(move || {
            let n = counter.fetch_add(1, Ordering::Relaxed);
            let (location, runs) = if n == 0 {
                (
                    "example:backups/host-a/repo",
                    vec![RemoteRun {
                        name: "20261205T030000Z".into(),
                        state: LocalRunState::Complete,
                        apps: 2,
                        bytes: 4096,
                    }],
                )
            } else {
                ("example:backups/host-b/repo", Vec::new())
            };
            Ok(Some(RemoteList {
                location: location.into(),
                runs,
            }))
        });

        let make_facts = |host: &str, local_state: LocalRunState| BackupFacts {
            local_enabled: true,
            folder: Some("/srv/backups/repo".into()),
            host: Some(host.into()),
            remote_location: Some(format!("example:backups/{host}/repo")),
            local: Ok(vec![LocalRun {
                name: "20261205T030000Z".into(),
                state: local_state,
                apps: 1,
                bytes: 512,
                modes: "snapshot".into(),
            }]),
            schedule: Ok(ScheduleStatus::Off),
        };

        // Initial remote listing for host-a arrives BEFORE the first facts for
        // host-b: host-a's remote run must be rejected rather than merged.
        backups.open(Instant::now());
        backups.wait_for_remote();
        backups.refresh(make_facts("host-b", LocalRunState::Incomplete), None, true);
        assert!(backups.last_remote.is_none());
        assert_eq!(backups.rows[0].place.label(), "local");
        assert!(backups.rows[0].read.is_err());
        assert!(backups.listing());
        backups.wait_for_remote();
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert_eq!(backups.rows[0].place.label(), "local");
    }

    fn host_facts(host: &str) -> BackupFacts {
        BackupFacts {
            local_enabled: true,
            folder: Some("/srv/backups/repo".into()),
            host: Some(host.into()),
            remote_location: Some(format!("example:backups/{host}/repo")),
            local: Ok(Vec::new()),
            schedule: Ok(holo_backup::overview::ScheduleStatus::Off),
        }
    }

    #[test]
    fn mismatch_in_stacks_view_marks_stale_without_looping() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let mut backups = Backups::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(Some(RemoteList {
                location: "example:backups/host-b/repo".into(),
                runs: Vec::new(),
            }))
        });
        backups.refresh(host_facts("host-a"), None, false);
        backups.request_remote();
        backups.wait_for_remote();
        assert!(!backups.listing());
        assert!(backups.last_remote.is_none());
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        // An in-flight host-b refresh arriving while on Stacks view must not
        // query the remote until Backups opens again.
        backups.refresh(host_facts("host-b"), None, false);
        assert!(!backups.listing());
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        backups.open(Instant::now());
        assert!(backups.listing());
        backups.wait_for_remote();
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert!(backups.last_remote.is_some());
    }

    #[test]
    fn old_host_listing_error_is_discarded_when_new_host_facts_arrive() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let mut backups = Backups::with_outcome(move |_| {
            if counter.fetch_add(1, Ordering::Relaxed) == 0 {
                RemoteOutcome {
                    location: QueriedLocation::Known(Some("example:backups/host-a/repo".into())),
                    list: Err("permission denied for host-a".into()),
                }
            } else {
                RemoteOutcome {
                    location: QueriedLocation::Known(Some("example:backups/host-b/repo".into())),
                    list: Ok(Some(RemoteList {
                        location: "example:backups/host-b/repo".into(),
                        runs: Vec::new(),
                    })),
                }
            }
        });
        backups.open(Instant::now());
        backups.wait_for_remote();
        backups.refresh(host_facts("host-b"), None, true);
        assert!(backups.last_remote.is_none());
        assert!(backups.listing());
        backups.wait_for_remote();
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        let list = backups
            .last_remote
            .as_ref()
            .unwrap()
            .list
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap();
        assert_eq!(list.location, "example:backups/host-b/repo");
    }

    #[test]
    fn inflight_old_host_listing_after_new_host_facts_relists_on_next_refresh() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let mut backups = Backups::new(move || {
            let loc = if counter.fetch_add(1, Ordering::Relaxed) == 0 {
                "example:backups/host-a/repo"
            } else {
                "example:backups/host-b/repo"
            };
            Ok(Some(RemoteList {
                location: loc.into(),
                runs: Vec::new(),
            }))
        });
        backups.open(Instant::now());
        backups.refresh(host_facts("host-b"), None, true);
        let report = backups
            .remote_job
            .as_ref()
            .unwrap()
            .receive
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert!(backups.finish_remote(report, None, true));
        assert!(backups.last_remote.is_none());
        assert!(!backups.listing());
        backups.refresh(host_facts("host-b"), None, true);
        assert!(backups.listing());
        backups.wait_for_remote();
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        let list = backups
            .last_remote
            .as_ref()
            .unwrap()
            .list
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap();
        assert_eq!(list.location, "example:backups/host-b/repo");
    }

    #[test]
    fn queued_rerun_defers_while_hidden_until_backups_reopens() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let mut backups = Backups::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(Some(empty_remote()))
        });
        backups.open(Instant::now());
        backups.request_remote(); // queues `rerun` while first listing runs
        backups.wait_for_remote_with(false); // finishes while Stacks view shows
        assert!(!backups.listing());
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        backups.open(Instant::now());
        assert!(backups.listing());
        backups.wait_for_remote();
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_command_during_a_listing_lists_again_on_the_next_open() {
        let mut backups = Backups::new(|| Ok(Some(empty_remote())));
        backups.open(Instant::now());
        backups.after_command(false);
        backups.wait_for_remote();
        assert!(!backups.listing());

        backups.open(Instant::now());
        assert!(backups.listing());
        backups.wait_for_remote();
    }

    #[test]
    fn opening_lists_only_when_the_cache_is_stale_or_failed() {
        let mut backups = Backups::new(|| Ok(Some(empty_remote())));
        backups.open(Instant::now());
        backups.wait_for_remote();
        let listed = backups.last_remote.as_ref().unwrap().at;

        backups.open(listed + REMOTE_MAX_AGE);
        assert!(!backups.listing());
        backups.open(listed + REMOTE_MAX_AGE + Duration::from_secs(1));
        backups.wait_for_remote();

        let mut backups = Backups::new(|| anyhow::bail!("remote unavailable"));
        backups.open(Instant::now());
        backups.wait_for_remote();
        backups.open(Instant::now());
        backups.wait_for_remote();
    }

    #[test]
    fn manual_refresh_lists_again_with_a_fresh_cache() {
        let mut app = App {
            backups: Backups::new(|| Ok(Some(empty_remote()))),
            ..App::default()
        };
        let toggle = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE);
        assert_eq!(input::key(&mut app, toggle), Effect::BackupsToggled);
        app.backups.wait_for_remote();
        input::key(&mut app, toggle);
        input::key(&mut app, toggle);
        assert!(!app.backups.listing());

        let refresh = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE);
        assert_eq!(input::key(&mut app, refresh), Effect::Refresh);
        assert!(app.backups.listing());
        app.backups.wait_for_remote();
    }

    #[test]
    fn a_command_lists_at_once_only_while_the_view_shows() {
        let mut backups = Backups::new(|| Ok(Some(empty_remote())));
        backups.open(Instant::now());
        backups.wait_for_remote();

        backups.after_command(false);
        assert!(!backups.listing());
        backups.open(Instant::now());
        assert!(backups.listing());
        backups.wait_for_remote();

        backups.after_command(true);
        assert!(backups.listing());
        backups.wait_for_remote();
    }

    #[test]
    fn requests_during_a_listing_queue_one_rerun() {
        let (called, calls) = mpsc::channel();
        let mut backups = Backups::new(move || {
            called.send(())?;
            Ok(None)
        });
        backups.request_remote();
        for _ in 0..3 {
            backups.request_remote();
        }

        backups.wait_for_remote();
        assert!(backups.listing());
        backups.wait_for_remote();
        assert!(!backups.listing());
        assert_eq!(calls.try_iter().count(), 2);
    }

    #[test]
    fn drop_stops_and_reaps_an_active_remote_probe() {
        use std::path::Path;
        use std::process::Command;

        let tmp = tempfile::tempdir().unwrap();
        let pid_file = tmp.path().join("rclone.pid");
        let worker_pid_file = pid_file.clone();
        let mut backups = Backups::with_cancel(move |cancel| {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", r#"printf '%s\n' "$$" > "$1"; exec sleep 30"#, "sh"])
                .arg(&worker_pid_file);
            let _ = cancel.output(&mut cmd);
            Ok(None)
        });
        backups.request_remote();

        let deadline = Instant::now() + Duration::from_secs(5);
        let pid = loop {
            let text = std::fs::read_to_string(&pid_file).unwrap_or_default();
            if !text.trim().is_empty() {
                break text.trim().to_owned();
            }
            assert!(Instant::now() < deadline, "remote probe did not start");
            thread::sleep(Duration::from_millis(10));
        };

        drop(backups);
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "remote probe {pid} survived drop"
        );
    }

    #[test]
    fn refresh_starts_remote_only_when_showing_and_stale_and_filter_matches_place() {
        use std::path::PathBuf;

        use holo_backup::overview::ScheduleStatus;

        let mut backups = Backups::new(|| Ok(None));
        let same_facts = || BackupFacts {
            local_enabled: true,
            folder: Some(PathBuf::from("/srv/backups/repo")),
            host: Some("host-a".into()),
            remote_location: None,
            local: Ok(vec![LocalRun {
                name: "20261201T030000Z".into(),
                state: LocalRunState::Complete,
                apps: 1,
                bytes: 512,
                modes: "snapshot".into(),
            }]),
            schedule: Ok(ScheduleStatus::Off),
        };
        // Mark stale while hidden (`showing = false`); refresh must not start listing.
        backups.refresh(same_facts(), None, false);
        backups.after_command(false);
        assert!(!backups.listing());

        // While still hidden (`showing = false`), stale facts do not start a listing.
        backups.refresh(same_facts(), None, false);
        assert!(!backups.listing());

        // Showing while stale starts a listing, and clears stale once finished.
        backups.refresh(same_facts(), None, true);
        assert!(backups.listing());
        backups.wait_for_remote();
        assert!(!backups.listing());

        // Showing when no longer stale does not start another listing.
        backups.refresh(same_facts(), None, true);
        assert!(!backups.listing());

        // `RunRow::matches_lower` matches on `place` alone (`local`).
        assert_eq!(backups.visible_rows(Some("local")).len(), 1);
        assert_eq!(backups.visible_rows(Some("remote")).len(), 0);
    }
}

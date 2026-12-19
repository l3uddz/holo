use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Result;
use holo_backup::overview::{
    LocalRun, LocalRunState, RemoteList, RemoteRun, has_partial_copy, remote_runs_cancellable,
};
use holo_config::Config;
use holo_sys::process::CancelHandle;
use ratatui::widgets::TableState;
use tracing::subscriber::{NoSubscriber, set_default};

use crate::app::clamp;
use crate::refresh::BackupFacts;

const REMOTE_MAX_AGE: Duration = Duration::from_mins(5);

type ListRemote = dyn Fn(&CancelHandle) -> Result<Option<RemoteList>> + Send + Sync;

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
    pub(crate) list: Result<Option<RemoteList>, String>,
}

impl RemoteReport {
    fn new(list: Result<Option<RemoteList>, String>) -> Self {
        Self {
            at: Instant::now(),
            list,
        }
    }
}

impl Default for Backups {
    fn default() -> Self {
        Self::with_cancel(|cancel| remote_runs_cancellable(&Config::load()?, cancel))
    }
}

impl Backups {
    #[cfg(test)]
    pub(crate) fn new(
        list_remote: impl Fn() -> Result<Option<RemoteList>> + Send + Sync + 'static,
    ) -> Self {
        Self::with_cancel(move |_| list_remote())
    }

    pub(crate) fn with_cancel(
        list_remote: impl Fn(&CancelHandle) -> Result<Option<RemoteList>> + Send + Sync + 'static,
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

    pub(crate) fn refresh(&mut self, facts: BackupFacts, filter: Option<&str>) {
        self.facts = Some(facts);
        self.rebuild_rows(filter);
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
                let listing = list(&worker_cancel).map_err(|err| format!("{err:#}"));
                let _ = send.send(RemoteReport::new(listing));
            });
        match started {
            Ok(worker) => {
                self.remote_job = Some(RemoteJob {
                    receive,
                    cancel,
                    worker: Some(worker),
                });
            }
            Err(err) => self.finish_remote(
                RemoteReport::new(Err(format!("start the remote listing: {err}"))),
                None,
            ),
        }
    }

    pub(crate) const fn listing(&self) -> bool {
        self.remote_job.is_some()
    }

    pub(crate) fn poll_remote_with(&mut self, filter: Option<&str>) {
        let Some(job) = &self.remote_job else {
            return;
        };
        let report = match job.receive.try_recv() {
            Ok(report) => report,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                RemoteReport::new(Err("remote listing stopped".into()))
            }
        };
        self.finish_remote(report, filter);
    }

    fn finish_remote(&mut self, report: RemoteReport, filter: Option<&str>) {
        if let Some(mut job) = self.remote_job.take()
            && let Some(worker) = job.worker.take()
        {
            let _ = worker.join();
        }
        self.last_remote = Some(report);
        self.rebuild_rows(filter);
        if std::mem::take(&mut self.rerun) {
            self.request_remote();
        }
    }

    fn rebuild_rows(&mut self, filter: Option<&str>) {
        let name = self.selected_with(filter).map(|row| row.name.clone());
        let local = self
            .facts
            .as_ref()
            .and_then(|facts| facts.local.as_deref().ok());
        let remote = self
            .last_remote
            .as_ref()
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
    pub(crate) read_local: Result<(), &'static str>,
    pub(crate) remove_local: Result<(), &'static str>,
    pub(crate) download: Result<(), &'static str>,
}

impl RunRow {
    fn matches_lower(&self, needle: &str) -> bool {
        self.name.to_lowercase().contains(needle)
            || self.state.to_lowercase().contains(needle)
            || self.place.label().contains(needle)
    }

    fn local(run: &LocalRun) -> Self {
        Self {
            name: run.name.clone(),
            state: run.state.to_string(),
            apps: Some(run.apps),
            bytes: run.bytes,
            place: RunPlace::Local,
            read_local: match run.state {
                LocalRunState::Complete | LocalRunState::Failed(_) => Ok(()),
                LocalRunState::Incomplete => Err("This run is incomplete."),
                LocalRunState::Unreadable(_) => Err("This run cannot be read."),
            },
            remove_local: Ok(()),
            download: Err("This run is already in backup_dir."),
        }
    }

    fn remote(run: &RemoteRun, local_listed: bool) -> Self {
        let (read_local, remove_local, download) = if local_listed {
            let not_local = Err("This run is not in backup_dir.");
            (
                not_local,
                not_local,
                run.uploaded
                    .then_some(())
                    .ok_or("This run is not uploaded."),
            )
        } else {
            let unavailable = Err("Cannot check backup_dir. Press r to refresh.");
            (unavailable, unavailable, unavailable)
        };
        Self {
            name: run.name.clone(),
            state: run.state().into(),
            apps: None,
            bytes: run.bytes,
            place: RunPlace::Remote,
            read_local,
            remove_local,
            download,
        }
    }
}

#[derive(Clone, Copy)]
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

fn merge(local: Option<&[LocalRun]>, remote: &[RemoteRun]) -> Vec<RunRow> {
    let local_runs = local.unwrap_or_default();
    let mut rows: BTreeMap<_, _> = local_runs
        .iter()
        .map(|run| (&run.name, RunRow::local(run)))
        .collect();
    for run in remote {
        rows.entry(&run.name)
            .and_modify(|row| {
                if run.uploaded {
                    row.place = RunPlace::Both;
                }
            })
            .or_insert_with(|| {
                let mut row = RunRow::remote(run, local.is_some());
                if row.download.is_ok() && has_partial_copy(local_runs, &run.name) {
                    row.download = Err("An unfinished copy is in backup_dir. Remove it first.");
                }
                row
            });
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
        let report = self
            .remote_job
            .as_ref()
            .unwrap()
            .receive
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        self.finish_remote(report, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use crate::app::{App, Effect};
    use crate::input;

    fn empty_remote() -> RemoteList {
        RemoteList {
            location: "example:backups/host".into(),
            runs: Vec::new(),
        }
    }

    #[test]
    fn a_partial_copy_blocks_the_download_of_its_run() {
        let local = [LocalRun {
            name: "20261201T030000Z.partial".into(),
            state: LocalRunState::Incomplete,
            apps: 0,
            bytes: 10,
            modes: String::new(),
        }];
        let remote = ["20261201T030000Z", "20261202T030000Z"].map(|name| RemoteRun {
            name: name.into(),
            uploaded: true,
            bytes: 10,
        });
        let rows = merge(Some(&local), &remote);
        let download = |name: &str| {
            rows.iter()
                .find(|row| row.name == name)
                .map(|row| row.download)
                .unwrap()
        };
        assert_eq!(
            download("20261201T030000Z"),
            Err("An unfinished copy is in backup_dir. Remove it first.")
        );
        assert_eq!(download("20261202T030000Z"), Ok(()));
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
}

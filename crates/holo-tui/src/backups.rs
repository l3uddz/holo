use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use holo_backup::overview::{LocalRun, LocalRunState, RemoteList, RemoteRun, remote_runs};
use holo_config::Config;
use ratatui::widgets::TableState;
use tracing::subscriber::{NoSubscriber, set_default};

use crate::refresh::BackupFacts;
use crate::state::clamp;

const REMOTE_MAX_AGE: Duration = Duration::from_mins(5);

type ListRemote = dyn Fn() -> Result<Option<RemoteList>> + Send + Sync;

pub(crate) struct Backups {
    pub(crate) facts: Option<BackupFacts>,
    pub(crate) last_remote: Option<RemoteReport>,
    pub(crate) rows: Vec<RunRow>,
    pub(crate) selection: TableState,
    list_remote: Arc<ListRemote>,
    remote_job: Option<Receiver<RemoteReport>>,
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
        Self::new(|| remote_runs(&Config::load()?))
    }
}

impl Backups {
    pub(crate) fn new(
        list_remote: impl Fn() -> Result<Option<RemoteList>> + Send + Sync + 'static,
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

    pub(crate) fn refresh(&mut self, facts: BackupFacts) {
        self.facts = Some(facts);
        self.rebuild_rows();
    }

    pub(crate) fn selected(&self) -> Option<&RunRow> {
        self.rows.get(self.selection.selected()?)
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
        let started = thread::Builder::new()
            .name("holo-tui-remote".into())
            .spawn(move || {
                let _quiet = set_default(NoSubscriber::default());
                let listing = list().map_err(|err| format!("{err:#}"));
                let _ = send.send(RemoteReport::new(listing));
            });
        match started {
            Ok(_) => self.remote_job = Some(receive),
            Err(err) => self.finish_remote(RemoteReport::new(Err(format!(
                "start the remote listing: {err}"
            )))),
        }
    }

    pub(crate) const fn listing(&self) -> bool {
        self.remote_job.is_some()
    }

    pub(crate) fn poll_remote(&mut self) {
        let Some(receive) = &self.remote_job else {
            return;
        };
        let report = match receive.try_recv() {
            Ok(report) => report,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                RemoteReport::new(Err("remote listing stopped".into()))
            }
        };
        self.finish_remote(report);
    }

    fn finish_remote(&mut self, report: RemoteReport) {
        self.remote_job = None;
        self.last_remote = Some(report);
        self.rebuild_rows();
        if std::mem::take(&mut self.rerun) {
            self.request_remote();
        }
    }

    fn rebuild_rows(&mut self) {
        let selected = self.selection.selected();
        let name = selected
            .and_then(|index| self.rows.get(index))
            .map(|row| &row.name);
        let local = self
            .facts
            .as_ref()
            .and_then(|facts| facts.local.as_deref().ok());
        let remote = self
            .last_remote
            .as_ref()
            .and_then(|last| last.list.as_ref().ok()?.as_ref())
            .map_or(&[][..], |list| list.runs.as_slice());
        let rows = merge(local, remote);
        let next = name.and_then(|name| rows.iter().position(|row| &row.name == name));
        self.selection
            .select(next.or_else(|| clamp(selected, rows.len())));
        self.rows = rows;
    }
}

pub(crate) struct RunRow {
    pub(crate) name: String,
    pub(crate) state: String,
    pub(crate) apps: Option<usize>,
    pub(crate) bytes: u64,
    pub(crate) place: RunPlace,
    pub(crate) read_local: Result<(), &'static str>,
    pub(crate) download: Result<(), &'static str>,
}

impl RunRow {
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
            download: Err("This run is already in backup_dir."),
        }
    }

    fn remote(run: &RemoteRun, local_listed: bool) -> Self {
        let (read_local, download) = if local_listed {
            (
                Err("This run is not in backup_dir."),
                run.uploaded
                    .then_some(())
                    .ok_or("This run is not uploaded."),
            )
        } else {
            let unavailable = Err("Cannot check backup_dir. Press r to refresh.");
            (unavailable, unavailable)
        };
        Self {
            name: run.name.clone(),
            state: run.state().into(),
            apps: None,
            bytes: run.bytes,
            place: RunPlace::Remote,
            read_local,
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

/// Whether `backup_dir` holds `<name>.partial`, which `holo backup download`
/// refuses to replace.
fn has_partial_copy(local: &[LocalRun], name: &str) -> bool {
    local
        .iter()
        .any(|run| run.name.strip_suffix(".partial") == Some(name))
}

#[cfg(test)]
impl Backups {
    pub(crate) fn wait_for_remote(&mut self) {
        let report = self
            .remote_job
            .as_ref()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        self.finish_remote(report);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use crate::state::{self, App, Effect};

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
        assert_eq!(state::key(&mut app, toggle), Effect::BackupsToggled);
        app.backups.wait_for_remote();
        state::key(&mut app, toggle);
        state::key(&mut app, toggle);
        assert!(!app.backups.listing());

        let refresh = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE);
        assert_eq!(state::key(&mut app, refresh), Effect::Refresh);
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
}

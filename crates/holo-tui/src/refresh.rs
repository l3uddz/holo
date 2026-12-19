use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context as _, Result};
use holo_backup::overview::{LocalRun, ScheduleStatus, local_runs, schedule_cancellable};
use holo_config::Config;
use holo_docker::overview::{Overview, overview_cancellable};
use holo_sys::process::CancelHandle;
use tracing::subscriber::{NoSubscriber, set_default};

const INTERVAL: Duration = Duration::from_secs(3);

pub(crate) struct Refresh {
    views: Option<Receiver<Result<Snapshot, String>>>,
    control: Arc<Control>,
    show_backups: Arc<AtomicBool>,
    cancel: CancelHandle,
    worker: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Control {
    state: Mutex<ControlState>,
    changed: Condvar,
}

#[derive(Default)]
struct ControlState {
    paused: bool,
    stopped: bool,
    wake: bool,
}

impl Control {
    fn lock(&self) -> MutexGuard<'_, ControlState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) {
        let mut state = self.lock();
        state.wake = true;
        self.changed.notify_all();
    }

    fn pause(&self) {
        let mut state = self.lock();
        state.paused = true;
        self.changed.notify_all();
    }

    fn resume(&self) {
        let mut state = self.lock();
        state.paused = false;
        state.wake = true;
        self.changed.notify_all();
    }

    fn stop(&self) {
        let mut state = self.lock();
        state.stopped = true;
        state.paused = false;
        self.changed.notify_all();
    }

    fn wait_while_paused(&self) -> bool {
        let mut state = self.lock();
        while state.paused && !state.stopped {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        !state.stopped
    }

    fn wait_interval(&self, interval: Duration) -> bool {
        let mut state = self.lock();
        if state.stopped {
            return false;
        }
        if state.wake {
            state.wake = false;
            return true;
        }
        let (mut state, _) = self
            .changed
            .wait_timeout(state, interval)
            .unwrap_or_else(PoisonError::into_inner);
        state.wake = false;
        !state.stopped
    }
}

pub(crate) struct Snapshot {
    pub(crate) stacks: Overview,
    pub(crate) backups: Option<BackupFacts>,
}

pub(crate) struct BackupFacts {
    pub(crate) folder: Option<PathBuf>,
    pub(crate) local: Result<Vec<LocalRun>, String>,
    pub(crate) schedule: Result<ScheduleStatus, String>,
}

impl Refresh {
    pub(crate) fn start() -> Result<Self> {
        Self::start_with(INTERVAL, |show_backups, cancel| {
            snapshot(show_backups, cancel).map_err(|err| format!("{err:#}"))
        })
    }

    fn start_with(
        interval: Duration,
        mut make: impl FnMut(&AtomicBool, &CancelHandle) -> Result<Snapshot, String> + Send + 'static,
    ) -> Result<Self> {
        // One pending snapshot at most: while the terminal belongs to
        // another command, the loop reads none, and the worker waits.
        let (send, views) = mpsc::sync_channel(1);
        let control = Arc::new(Control::default());
        let show_backups = Arc::new(AtomicBool::new(false));
        let cancel = CancelHandle::new();
        let worker_control = Arc::clone(&control);
        let watching_backups = Arc::clone(&show_backups);
        let worker_cancel = cancel.clone();
        let worker = thread::Builder::new()
            .name("holo-tui-refresh".into())
            .spawn(move || {
                let _quiet = set_default(NoSubscriber::default());
                poll(&send, &worker_control, interval, || {
                    make(&watching_backups, &worker_cancel)
                });
            })
            .context("failed to start the stack refresh thread")?;
        Ok(Self {
            views: Some(views),
            control,
            show_backups,
            cancel,
            worker: Some(worker),
        })
    }

    pub(crate) fn drain(&self) -> Vec<Result<Snapshot, String>> {
        self.views
            .as_ref()
            .map_or_else(Vec::new, |views| views.try_iter().collect())
    }

    pub(crate) fn request(&self) {
        self.control.wake();
    }

    pub(crate) fn set_backups(&self, showing: bool) {
        self.show_backups.store(showing, Ordering::Release);
        self.request();
    }

    pub(crate) fn pause(&self) {
        self.control.pause();
    }

    pub(crate) fn resume(&self) {
        self.control.resume();
    }

    /// Stops the worker thread and kills and reaps any running background
    /// probe subprocesses before exit or `exec`.
    pub(crate) fn stop(&mut self) {
        self.control.stop();
        self.cancel.cancel();
        drop(self.views.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for Refresh {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Sends `make()` every `interval`, or sooner on a wake, until stopped or the
/// receiver closes. A full `send` blocks, so nothing piles up.
fn poll<T>(
    send: &SyncSender<T>,
    control: &Control,
    interval: Duration,
    mut make: impl FnMut() -> T,
) {
    loop {
        if !control.wait_while_paused() {
            break;
        }
        if send.send(make()).is_err() || !control.wait_interval(interval) {
            break;
        }
    }
}

fn snapshot(show_backups: &AtomicBool, cancel: &CancelHandle) -> Result<Snapshot> {
    let config = Config::load()?;
    let stacks = overview_cancellable(&config, cancel);
    let backups =
        (show_backups.load(Ordering::Acquire) && !cancel.is_cancelled()).then(|| BackupFacts {
            folder: config.backup_dir(),
            local: local_runs(&config).map_err(|err| format!("{err:#}")),
            schedule: schedule_cancellable(cancel).map_err(|err| format!("{err:#}")),
        });
    Ok(Snapshot { stacks, backups })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    use super::*;

    #[test]
    fn polling_waits_while_nothing_reads_and_stops_when_the_reader_goes() {
        let (send, views) = mpsc::sync_channel(1);
        let control = Arc::new(Control::default());
        let made = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&made);
        let worker_control = Arc::clone(&control);
        let worker = thread::spawn(move || {
            poll(&send, &worker_control, Duration::from_millis(1), || {
                counter.fetch_add(1, Ordering::Relaxed)
            });
        });
        thread::sleep(Duration::from_millis(50));
        // One snapshot waits in the channel and one blocks in `send`.
        assert!(made.load(Ordering::Relaxed) <= 2);
        views.recv().unwrap();
        views.recv().unwrap();
        views.recv().unwrap();
        assert!(made.load(Ordering::Relaxed) >= 3);
        drop(views);
        worker.join().unwrap();
    }

    #[test]
    fn pause_stops_new_refreshes_until_resumed() {
        let (send, views) = mpsc::sync_channel(1);
        let control = Arc::new(Control::default());
        let made = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&made);
        let worker_control = Arc::clone(&control);
        let worker = thread::spawn(move || {
            poll(&send, &worker_control, Duration::from_millis(5), || {
                counter.fetch_add(1, Ordering::Relaxed)
            });
        });

        views.recv_timeout(Duration::from_secs(2)).unwrap();
        control.pause();
        // Drain at most one already-in-flight snapshot.
        thread::sleep(Duration::from_millis(20));
        while views.try_recv().is_ok() {}
        let paused_count = made.load(Ordering::Relaxed);
        thread::sleep(Duration::from_millis(40));
        assert_eq!(made.load(Ordering::Relaxed), paused_count);

        control.resume();
        views.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(made.load(Ordering::Relaxed) > paused_count);

        control.stop();
        drop(views);
        worker.join().unwrap();
    }

    #[test]
    fn drop_stops_and_reaps_an_active_background_probe() {
        let tmp = tempfile::tempdir().unwrap();
        let pid_file = tmp.path().join("probe.pid");
        let worker_pid_file = pid_file.clone();
        let refresh = Refresh::start_with(Duration::from_secs(60), move |_, cancel| {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", r#"printf '%s\n' "$$" > "$1"; exec sleep 30"#, "sh"])
                .arg(&worker_pid_file);
            let _ = cancel.output(&mut cmd);
            Ok(Snapshot {
                stacks: Overview::default(),
                backups: None,
            })
        })
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let pid = loop {
            let text = std::fs::read_to_string(&pid_file).unwrap_or_default();
            if !text.trim().is_empty() {
                break text.trim().to_owned();
            }
            assert!(Instant::now() < deadline, "refresh probe did not start");
            thread::sleep(Duration::from_millis(10));
        };

        drop(refresh);
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "refresh probe {pid} survived drop"
        );
    }
}

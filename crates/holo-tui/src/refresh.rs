use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result};
use holo_backup::overview::{LocalRun, ScheduleStatus, local_runs, schedule};
use holo_config::Config;
use holo_docker::overview::{Overview, overview};
use tracing::subscriber::{NoSubscriber, set_default};

const INTERVAL: Duration = Duration::from_secs(3);

pub(crate) struct Refresh {
    pub(crate) views: Receiver<Result<Snapshot, String>>,
    request: SyncSender<()>,
    show_backups: Arc<AtomicBool>,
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
        // One pending snapshot at most: while the terminal belongs to
        // another command, the loop reads none, and the worker waits.
        let (send, views) = mpsc::sync_channel(1);
        let (request, wake) = mpsc::sync_channel(1);
        let show_backups = Arc::new(AtomicBool::new(false));
        let watching_backups = Arc::clone(&show_backups);
        thread::Builder::new()
            .name("holo-tui-refresh".into())
            .spawn(move || {
                let _quiet = set_default(NoSubscriber::default());
                poll(&send, &wake, INTERVAL, || {
                    snapshot(&watching_backups).map_err(|err| format!("{err:#}"))
                });
            })
            .context("failed to start the stack refresh thread")?;
        Ok(Self {
            views,
            request,
            show_backups,
        })
    }

    pub(crate) fn request(&self) {
        // A queued request already wakes the next refresh.
        let _ = self.request.try_send(());
    }

    pub(crate) fn set_backups(&self, showing: bool) {
        self.show_backups.store(showing, Ordering::Relaxed);
        self.request();
    }
}

/// Sends `make()` every `interval`, or sooner on a `wake`, until either
/// channel closes. A full `send` blocks, so nothing piles up.
fn poll<T>(
    send: &SyncSender<T>,
    wake: &Receiver<()>,
    interval: Duration,
    mut make: impl FnMut() -> T,
) {
    loop {
        if send.send(make()).is_err()
            || wake.recv_timeout(interval) == Err(RecvTimeoutError::Disconnected)
        {
            break;
        }
    }
}

fn snapshot(show_backups: &AtomicBool) -> Result<Snapshot> {
    let config = Config::load()?;
    let stacks = overview(&config);
    let backups = show_backups.load(Ordering::Relaxed).then(|| BackupFacts {
        folder: config.backup_dir(),
        local: local_runs(&config).map_err(|err| format!("{err:#}")),
        schedule: schedule().map_err(|err| format!("{err:#}")),
    });
    Ok(Snapshot { stacks, backups })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    #[test]
    fn polling_waits_while_nothing_reads_and_stops_when_the_reader_goes() {
        let (send, views) = mpsc::sync_channel(1);
        let (_request, wake) = mpsc::sync_channel::<()>(1);
        let made = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&made);
        let worker = thread::spawn(move || {
            poll(&send, &wake, Duration::from_millis(1), || {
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
}

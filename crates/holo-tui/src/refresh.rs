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
        let (send, views) = mpsc::channel();
        let (request, wake) = mpsc::sync_channel(1);
        let show_backups = Arc::new(AtomicBool::new(false));
        let watching_backups = Arc::clone(&show_backups);
        thread::Builder::new()
            .name("holo-tui-refresh".into())
            .spawn(move || {
                let _quiet = set_default(NoSubscriber::default());
                loop {
                    let view = snapshot(&watching_backups).map_err(|err| format!("{err:#}"));
                    if send.send(view).is_err()
                        || wake.recv_timeout(INTERVAL) == Err(RecvTimeoutError::Disconnected)
                    {
                        break;
                    }
                }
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

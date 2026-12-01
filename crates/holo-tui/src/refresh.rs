use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result};
use holo_config::Config;
use holo_docker::overview::{Overview, overview};
use tracing::subscriber::{NoSubscriber, set_default};

const INTERVAL: Duration = Duration::from_secs(3);

pub(crate) struct Refresh {
    pub(crate) views: Receiver<Result<Overview, String>>,
    request: SyncSender<()>,
}

impl Refresh {
    pub(crate) fn start() -> Result<Self> {
        let (send, views) = mpsc::channel();
        let (request, wake) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("holo-tui-refresh".into())
            .spawn(move || {
                let _quiet = set_default(NoSubscriber::default());
                loop {
                    let view = Config::load()
                        .map(|config| overview(&config))
                        .map_err(|err| format!("{err:#}"));
                    if send.send(view).is_err()
                        || wake.recv_timeout(INTERVAL) == Err(RecvTimeoutError::Disconnected)
                    {
                        break;
                    }
                }
            })
            .context("failed to start the stack refresh thread")?;
        Ok(Self { views, request })
    }

    pub(crate) fn request(&self) {
        // A queued request already wakes the next refresh.
        let _ = self.request.try_send(());
    }
}

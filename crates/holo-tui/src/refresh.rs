use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result};
use holo_backup::overview::{
    LocalRun, ScheduleStatus, effective_host, local_enabled, local_repo_dir,
    local_runs_cancellable, remote_location, repo_snapshots_mtime, schedule_cancellable,
};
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

#[derive(Default, PartialEq, Eq)]
enum RunState {
    #[default]
    Running,
    Paused,
    Stopped,
}

#[derive(Default)]
struct ControlState {
    run: RunState,
    wake: bool,
    force_local: bool,
}

impl Control {
    fn lock(&self) -> MutexGuard<'_, ControlState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) {
        let mut state = self.lock();
        state.wake = true;
        state.force_local = true;
        self.changed.notify_all();
    }

    fn take_force_local(&self) -> bool {
        let mut state = self.lock();
        std::mem::take(&mut state.force_local)
    }

    fn pause(&self) {
        let mut state = self.lock();
        if state.run != RunState::Stopped {
            state.run = RunState::Paused;
        }
        self.changed.notify_all();
    }

    fn resume(&self) {
        let mut state = self.lock();
        if state.run != RunState::Stopped {
            state.run = RunState::Running;
        }
        state.wake = true;
        state.force_local = true;
        self.changed.notify_all();
    }

    fn stop(&self) {
        let mut state = self.lock();
        state.run = RunState::Stopped;
        self.changed.notify_all();
    }

    fn wait_while_paused(&self) -> bool {
        let mut state = self.lock();
        loop {
            match state.run {
                RunState::Running => return true,
                RunState::Stopped => return false,
                RunState::Paused => {
                    state = self
                        .changed
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            }
        }
    }

    fn wait_interval(&self, interval: Duration) -> bool {
        let mut state = self.lock();
        if state.run == RunState::Stopped {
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
        state.run != RunState::Stopped
    }
}

pub(crate) struct Snapshot {
    pub(crate) stacks: Overview,
    pub(crate) backups: Option<BackupFacts>,
}

pub(crate) struct BackupFacts {
    pub(crate) local_enabled: bool,
    pub(crate) folder: Option<PathBuf>,
    pub(crate) host: Option<String>,
    pub(crate) remote_location: Option<String>,
    pub(crate) local: Result<Vec<LocalRun>, String>,
    pub(crate) schedule: Result<ScheduleStatus, String>,
}

#[derive(PartialEq, Eq)]
struct LocalCacheKey {
    folder: Option<PathBuf>,
    host: Option<String>,
    mtime: Option<SystemTime>,
}

struct LocalCache {
    key: LocalCacheKey,
    runs: Vec<LocalRun>,
}

impl LocalCache {
    fn read(
        slot: &mut Option<Self>,
        key: LocalCacheKey,
        enabled: bool,
        force: bool,
        fetch: impl FnOnce() -> Result<Vec<LocalRun>, String>,
    ) -> Result<Vec<LocalRun>, String> {
        if !enabled {
            *slot = None;
            return Ok(Vec::new());
        }
        if !force
            && let Some(cached) = slot.as_ref()
            && key.mtime.is_some()
            && cached.key == key
        {
            return Ok(cached.runs.clone());
        }
        match fetch() {
            Ok(runs) => {
                *slot = Some(Self {
                    key,
                    runs: runs.clone(),
                });
                Ok(runs)
            }
            Err(err) => {
                *slot = None;
                Err(err)
            }
        }
    }
}

impl Refresh {
    pub(crate) fn start() -> Result<Self> {
        let mut local_cache = None;
        Self::start_with(INTERVAL, move |show_backups, force_local, cancel| {
            snapshot(show_backups, force_local, &mut local_cache, cancel)
                .map_err(|err| format!("{err:#}"))
        })
    }

    fn start_with(
        interval: Duration,
        mut make: impl FnMut(&AtomicBool, bool, &CancelHandle) -> Result<Snapshot, String>
        + Send
        + 'static,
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
                    let force_local = worker_control.take_force_local();
                    make(&watching_backups, force_local, &worker_cancel)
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
        if send.send(make()).is_err() {
            break;
        }
        if !control.wait_interval(interval) {
            break;
        }
    }
}

fn snapshot(
    show_backups: &AtomicBool,
    force_local: bool,
    local_cache: &mut Option<LocalCache>,
    cancel: &CancelHandle,
) -> Result<Snapshot> {
    let config = Config::load()?;
    let stacks = overview_cancellable(&config, cancel);
    let backups = if show_backups.load(Ordering::Acquire) && !cancel.is_cancelled() {
        let enabled = local_enabled(&config);
        let folder = local_repo_dir(&config);
        let host = effective_host(&config);
        let key = LocalCacheKey {
            folder: folder.clone(),
            host: host.clone(),
            mtime: repo_snapshots_mtime(&config),
        };
        let local = LocalCache::read(local_cache, key, enabled, force_local, || {
            local_runs_cancellable(&config, cancel).map_err(|err| format!("{err:#}"))
        });
        if cancel.is_cancelled() {
            *local_cache = None;
        }
        Some(BackupFacts {
            local_enabled: enabled,
            folder,
            host,
            remote_location: remote_location(&config),
            local,
            schedule: schedule_cancellable(cancel).map_err(|err| format!("{err:#}")),
        })
    } else {
        *local_cache = None;
        None
    };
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
        let refresh = Refresh::start_with(Duration::from_secs(60), move |_, _, cancel| {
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

    #[test]
    fn local_cache_skips_automatic_ticks_when_mtime_matches_and_refreshes_on_change_or_force() {
        use std::cell::Cell;

        use holo_backup::overview::LocalRunState;

        let folder = Some(PathBuf::from("/srv/backups/repo"));
        let t1 = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let t2 = SystemTime::UNIX_EPOCH + Duration::from_secs(200);
        let mut cache = None;
        let calls = Cell::new(0_usize);

        let steps: Vec<_> = [
            (true, Some("host-a"), Some(t1), false),  // initial read
            (true, Some("host-a"), Some(t1), false),  // unchanged automatic tick -> cached
            (true, Some("host-b"), Some(t1), false),  // changed hostname -> re-probed
            (true, Some("host-b"), Some(t1), true),   // forced refresh -> re-probed
            (true, Some("host-b"), Some(t2), false),  // changed mtime -> re-probed
            (false, Some("host-b"), Some(t2), false), // local disabled -> cleared without probing
        ]
        .into_iter()
        .map(|(enabled, host, mtime, force)| {
            let key = LocalCacheKey {
                folder: folder.clone(),
                host: host.map(str::to_owned),
                mtime,
            };
            let runs = LocalCache::read(&mut cache, key, enabled, force, || {
                let next = calls.get() + 1;
                calls.set(next);
                Ok(vec![LocalRun {
                    name: format!("2026120{next}T030000Z"),
                    state: LocalRunState::Complete,
                    apps: 1,
                    bytes: 1024,
                    modes: "snapshot".into(),
                }])
            })
            .unwrap();
            (runs.into_iter().next().map(|r| r.name), calls.get())
        })
        .collect();

        assert_eq!(
            steps,
            [
                (Some("20261201T030000Z".into()), 1),
                (Some("20261201T030000Z".into()), 1),
                (Some("20261202T030000Z".into()), 2),
                (Some("20261203T030000Z".into()), 3),
                (Some("20261204T030000Z".into()), 4),
                (None, 4),
            ]
        );
    }

    #[test]
    fn control_and_refresh_handle_wake_backups_pause_resume_and_stop() {
        let control = Control::default();
        assert!(!control.take_force_local());
        control.wake();
        assert!(control.take_force_local());
        assert!(!control.take_force_local());
        assert!(control.wait_interval(Duration::from_millis(50)));
        control.stop();
        assert!(!control.wait_interval(Duration::from_millis(50)));

        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_worker = Arc::clone(&seen);
        let refresh = Refresh::start_with(Duration::from_secs(8), move |show_backups, force, _| {
            seen_worker
                .lock()
                .unwrap()
                .push((show_backups.load(Ordering::Acquire), force));
            Ok(Snapshot {
                stacks: Overview::default(),
                backups: None,
            })
        })
        .unwrap();

        let wait_for = |target: usize| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                for _ in refresh.drain() {}
                if seen.lock().unwrap().len() >= target {
                    return;
                }
                assert!(Instant::now() < deadline, "timed out waiting for {target}");
                thread::sleep(Duration::from_millis(5));
            }
        };

        wait_for(1);
        refresh.set_backups(true);
        wait_for(2);
        assert_eq!(seen.lock().unwrap()[1], (true, true));

        refresh.pause();
        refresh.request();
        thread::sleep(Duration::from_millis(25));
        assert_eq!(seen.lock().unwrap().len(), 2);

        refresh.resume();
        wait_for(3);
        assert_eq!(seen.lock().unwrap()[2], (true, true));
    }

    #[test]
    fn snapshot_omits_backups_when_hidden_or_cancelled() {
        use std::os::unix::fs::PermissionsExt as _;

        const BIN_ENV: &str = "HOLO_TEST_TUI_REFRESH_BIN";
        const TEST: &str = "refresh::tests::snapshot_omits_backups_when_hidden_or_cancelled";
        let Some(bin_dir) = std::env::var_os(BIN_ENV) else {
            let exe = std::env::current_exe().unwrap();
            let tmp = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
            let bin = tmp.path().join("bin");
            let conf = tmp.path().join("config");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::create_dir_all(conf.join("holo")).unwrap();
            let home = tmp.path().join("home");
            std::fs::create_dir_all(&home).unwrap();
            std::fs::write(conf.join("holo/config.toml"), "backup_keep_local = 0\n").unwrap();
            let output = Command::new(&exe)
                .args(["--exact", TEST, "--test-threads=1"])
                .env_clear()
                .env(BIN_ENV, &bin)
                .env("HOME", &home)
                .env("XDG_CONFIG_HOME", &conf)
                .env("PATH", &bin)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "refresh snapshot probe failed: {stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };

        let docker = PathBuf::from(bin_dir).join("docker");
        std::fs::write(&docker, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut cache = None;
        let active = CancelHandle::new();
        let hidden = snapshot(&AtomicBool::new(false), false, &mut cache, &active).unwrap();
        assert!(hidden.backups.is_none());

        let cancelled = CancelHandle::new();
        cancelled.cancel();
        let skipped = snapshot(&AtomicBool::new(true), false, &mut cache, &cancelled).unwrap();
        assert!(skipped.backups.is_none());
    }
}

//! Interactive shell editor invocation and signal forwarding for
//! `holo docker override`.

use std::env;
use std::fs;
use std::io;
use std::os::unix::process::ExitStatusExt as _;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use holo_sys::signals::{ConditionalDefaults, SignalFilter, unignored};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process};
use signal_hook::SigId;
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use signal_hook::{flag, low_level};
use tracing::warn;

/// The variable that names the editor, and its value.
pub(super) fn editor() -> (&'static str, String) {
    editor_from(|var| env::var_os(var).map(|value| value.to_string_lossy().into_owned()))
}

fn editor_from(get: impl Fn(&str) -> Option<String>) -> (&'static str, String) {
    for var in ["VISUAL", "EDITOR"] {
        if let Some(value) = get(var) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return (var, trimmed.to_owned());
            }
        }
    }
    ("the fallback", "vi".to_owned())
}

/// Runs `editor`, which is shell text, on `path`, with the terminal.
pub(super) fn run_editor(editor: &str, path: &Path) -> Result<()> {
    let mut signals = EditorSignals::new()?;
    let child = Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(path)
        .spawn()
        .context("cannot start sh")?;
    let status = signals.wait(child).context("cannot wait for sh")?;
    // Restore defaults before inspecting the result and validating the stack.
    signals.defaults.restore();
    if let Some(signal) = signals.interruption(status) {
        bail!("the editor session was interrupted by {signal}");
    }
    ensure!(status.success(), "it exited with {status}");
    Ok(())
}

struct EditorSignals {
    defaults: ConditionalDefaults,
    hangup: Arc<AtomicBool>,
    terminate: Arc<AtomicBool>,
    recorders: Vec<SigId>,
}

impl EditorSignals {
    fn new() -> Result<Self> {
        let (defaults_signals, watch_hup, watch_term) =
            editor_signal_sets(unignored(&[SIGINT, SIGQUIT, SIGHUP, SIGTERM]));
        let mut signals = Self {
            defaults: ConditionalDefaults::register(
                &defaults_signals,
                "cannot set the default editor signal action",
            )?,
            hangup: Arc::default(),
            terminate: Arc::default(),
            recorders: Vec::new(),
        };
        for (watch, signal, received) in [
            (watch_hup, SIGHUP, &signals.hangup),
            (watch_term, SIGTERM, &signals.terminate),
        ] {
            if watch {
                let id = flag::register(signal, Arc::clone(received))
                    .context("cannot record editor signals")?;
                signals.recorders.push(id);
            }
        }
        signals.defaults.suppress();
        Ok(signals)
    }

    fn wait(&self, mut child: Child) -> io::Result<ExitStatus> {
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(status);
            }
            let forwarded = if self.terminate.load(Ordering::SeqCst) {
                Some(Signal::TERM)
            } else if self.hangup.load(Ordering::SeqCst) {
                Some(Signal::HUP)
            } else {
                None
            };
            if let Some(signal) = forwarded {
                return forward_signal(&mut child, signal);
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn interruption(&self, status: ExitStatus) -> Option<&'static str> {
        if self.terminate.load(Ordering::SeqCst) || status.signal() == Some(SIGTERM) {
            Some("SIGTERM")
        } else if self.hangup.load(Ordering::SeqCst) || status.signal() == Some(SIGHUP) {
            Some("SIGHUP")
        } else {
            None
        }
    }
}

fn editor_signal_sets(filter: SignalFilter) -> (Vec<i32>, bool, bool) {
    match filter {
        SignalFilter::Known(allowed) => {
            let watch_hup = allowed.contains(&SIGHUP);
            let watch_term = allowed.contains(&SIGTERM);
            (allowed, watch_hup, watch_term)
        }
        // When `/proc/self/status` is unreadable, leave foreground terminal
        // signals (SIGINT/SIGQUIT) alone while still forwarding HUP/TERM.
        SignalFilter::Unknown => (vec![SIGHUP, SIGTERM], true, true),
    }
}

/// Forwards `signal` to `sh`'s direct child processes (so editors spawned
/// without `exec` do not survive orphaned behind `sh`) and waits for them to
/// exit before signalling `sh` itself if it keeps running.
fn forward_signal(child: &mut Child, signal: Signal) -> io::Result<ExitStatus> {
    let children = direct_children(child.id());
    if children.is_empty() {
        signal_shell(child, signal);
        return child.wait();
    }
    signal_all(&children, signal);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let current = direct_children(child.id());
        if !children.iter().any(|pid| current.contains(pid)) {
            signal_all(&current, signal);
            signal_shell(child, signal);
            return child.wait();
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn signal_all(pids: &[Pid], signal: Signal) {
    for &pid in pids {
        let _ = kill_process(pid, signal);
    }
}

fn should_warn_signal_err(err: Errno) -> bool {
    err != Errno::SRCH
}

fn signal_shell(child: &Child, signal: Signal) {
    // The child is still unreaped, so its PID cannot be reused.
    if let Err(err) = kill_process(Pid::from_child(child), signal)
        && should_warn_signal_err(err)
    {
        warn!(
            "cannot forward {} to the editor shell: {err}",
            low_level::signal_name(signal.as_raw()).unwrap_or("signal")
        );
    }
}

fn direct_children(parent: u32) -> Vec<Pid> {
    let path = format!("/proc/{parent}/task/{parent}/children");
    if let Ok(text) = fs::read_to_string(&path) {
        return parse_pids(&text);
    }
    direct_children_from_proc(Path::new("/proc"), parent)
}

fn parse_pids(text: &str) -> Vec<Pid> {
    text.split_whitespace()
        .filter_map(|token| token.parse::<i32>().ok().and_then(Pid::from_raw))
        .collect()
}

fn direct_children_from_proc(proc_dir: &Path, parent: u32) -> Vec<Pid> {
    let Ok(entries) = fs::read_dir(proc_dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Some(pid_raw) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
        else {
            continue;
        };
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        if stat_ppid(&stat) == Some(parent)
            && let Some(pid) = Pid::from_raw(pid_raw)
        {
            found.push(pid);
        }
    }
    found
}

fn stat_ppid(stat: &str) -> Option<u32> {
    let (_, after_comm) = stat.rsplit_once(')')?;
    after_comm.split_whitespace().nth(1)?.parse().ok()
}

impl Drop for EditorSignals {
    fn drop(&mut self) {
        self.defaults.restore();
        for id in self.recorders.drain(..) {
            low_level::unregister(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_skips_empty_and_whitespace_only_variables() {
        let pick = |visual: Option<&str>, editor: Option<&str>| {
            editor_from(|var| match var {
                "VISUAL" => visual.map(str::to_owned),
                "EDITOR" => editor.map(str::to_owned),
                _ => None,
            })
        };
        assert_eq!(
            pick(Some("   \t "), Some(" nano -w ")),
            ("EDITOR", "nano -w".into())
        );
        assert_eq!(pick(Some(""), Some("   ")), ("the fallback", "vi".into()));
        assert_eq!(
            pick(Some(" FOO=1 vim "), Some("nano")),
            ("VISUAL", "FOO=1 vim".into())
        );
    }

    #[test]
    fn editor_signal_sets_respect_known_ignores_and_stay_conservative_on_unknown() {
        assert_eq!(
            editor_signal_sets(SignalFilter::Known(vec![SIGINT, SIGTERM])),
            (vec![SIGINT, SIGTERM], false, true)
        );
        assert_eq!(
            editor_signal_sets(SignalFilter::Unknown),
            (vec![SIGHUP, SIGTERM], true, true)
        );
    }

    #[test]
    fn stat_ppid_handles_parentheses_and_spaces_in_comm() {
        assert_eq!(stat_ppid("42 (vim (edit) 1) S 17 17 17 0"), Some(17));
        assert_eq!(stat_ppid("10 (sh) S 1 1 1 0"), Some(1));
        assert_eq!(stat_ppid("broken"), None);

        let dir = tempfile::TempDir::new().unwrap();
        fs::create_dir(dir.path().join("100")).unwrap();
        fs::write(dir.path().join("100/stat"), "100 (editor) S 55 55 55 0").unwrap();
        fs::create_dir(dir.path().join("101")).unwrap();
        fs::write(dir.path().join("101/stat"), "101 (other) S 1 1 1 0").unwrap();
        assert_eq!(
            direct_children_from_proc(dir.path(), 55),
            vec![Pid::from_raw(100).unwrap()]
        );
    }

    #[test]
    fn should_warn_signal_err_ignores_only_esrch() {
        assert!(!should_warn_signal_err(Errno::SRCH));
        assert!(should_warn_signal_err(Errno::PERM));
    }

    #[test]
    fn editor_signals_drop_unregisters_signal_recorders() {
        use signal_hook::consts::SIGUSR1;

        const CHILD_ENV: &str = "HOLO_TEST_EDITOR_SIGNALS_DROP";
        const TEST: &str =
            "overrides::editor::tests::editor_signals_drop_unregisters_signal_recorders";
        if env::var_os(CHILD_ENV).is_none() {
            let output = Command::new(env::current_exe().unwrap())
                .args(["--exact", TEST, "--test-threads=1"])
                .env(CHILD_ENV, "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "editor signals probe failed: {stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        // Keep SIGUSR1 handled harmlessly after `EditorSignals` drops.
        let keeper = Arc::new(AtomicBool::new(false));
        let keep_id = flag::register(SIGUSR1, Arc::clone(&keeper)).unwrap();
        let watched = Arc::new(AtomicBool::new(false));
        let watched_id = flag::register(SIGUSR1, Arc::clone(&watched)).unwrap();
        let signals = EditorSignals {
            defaults: ConditionalDefaults::register(&[], "test").unwrap(),
            hangup: Arc::default(),
            terminate: Arc::default(),
            recorders: vec![watched_id],
        };
        drop(signals);
        low_level::raise(SIGUSR1).unwrap();
        assert!(keeper.load(Ordering::SeqCst));
        assert!(!watched.load(Ordering::SeqCst));
        low_level::unregister(keep_id);
    }
}

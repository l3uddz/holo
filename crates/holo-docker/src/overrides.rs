//! `holo docker override`: change a service's `compose.local.yml`, with
//! flags that set or remove labels and environment variables, or in the
//! user's editor, then validate the stack as `holo docker config` does.
//!
//! Values may be secrets, so no log line or error holds one, nor a line of
//! the file. A flag edit that fails validation is rolled back.

use std::env;
use std::fs::{self, File};
use std::io;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use holo_config::Config;
use holo_log::{done, note, step};
use holo_sys::signals::{ConditionalDefaults, SignalFilter, unignored};
use rustix::fs::{self as sys, CWD, Mode, OFlags};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process};
use signal_hook::SigId;
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use signal_hook::{flag, low_level};
use tracing::{debug, error, warn};

use crate::address::Found;
use crate::deploy::Deployment;
use crate::files::{self, Dir, Published, Version};
use crate::local_yaml::{self, Applied, Edit, Map};
use crate::lock::{StackLock, StackLockHeld};
use crate::stack::{LOCAL_FILE, Service, Stack, check_compose_name};

/// What the user asked `override` to do.
pub(crate) struct Request<'a> {
    /// The service's address, such as `web` or `home/web`.
    pub(crate) service: &'a str,
    /// `--label KEY=VALUE`, as given.
    pub(crate) labels: &'a [String],
    /// `--env KEY=VALUE`, as given.
    pub(crate) envs: &'a [String],
    pub(crate) unset_labels: &'a [String],
    pub(crate) unset_envs: &'a [String],
    /// `--compose-service`: the Compose service the flags write under.
    pub(crate) compose_service: Option<&'a str>,
    /// How many arguments followed the service.
    pub(crate) extra: usize,
}

/// Checks the arguments of `holo docker override`, before holo selects a
/// stack or reads any of its files. Fails for a stray argument, a malformed
/// one, an invalid key, or a key given twice, and never shows a value.
/// Returns the edits the flags ask for.
pub(crate) fn check<'a>(request: &Request<'a>) -> Result<Vec<Edit<'a>>> {
    // clap would show a stray argument, which may be a value.
    ensure!(
        request.extra == 0,
        "holo docker override takes one service; give each value as KEY=VALUE"
    );
    let edits = edits(request)?;
    if let Some(name) = request.compose_service {
        ensure!(
            !edits.is_empty(),
            "--compose-service needs --label, --env, --unset-label or --unset-env"
        );
        check_compose_name(name)?;
    }
    Ok(edits)
}

/// Runs `holo docker override` on the service that `request` names,
/// `found` in a registered stack, with the `edits` that [`check`] returned
/// for it.
pub(crate) fn run(
    found: &Found,
    config: &Config,
    request: &Request<'_>,
    edits: &[Edit<'_>],
) -> Result<()> {
    let target = Override {
        stack: &found.stack,
        config,
        id: found.id(),
        stack_name: &found.stack_name,
        compose: request.compose_service.unwrap_or(found.service.name()),
        service: &found.service,
    };
    if edits.is_empty() {
        target.edit_in_editor()
    } else {
        target.apply_flags(edits)
    }
}

/// The edits the flags ask for, checked. A malformed argument is never
/// shown, because it may be a value.
fn edits<'a>(request: &Request<'a>) -> Result<Vec<Edit<'a>>> {
    let mut edits = Vec::new();
    for (map, flag, args) in [
        (Map::Labels, "--label", request.labels),
        (Map::Environment, "--env", request.envs),
    ] {
        for arg in args {
            // An argument that starts with `-` looks like a mistyped flag,
            // and its key may be a value.
            ensure!(!arg.starts_with('-'), "{flag} needs KEY=VALUE, not a flag");
            let (key, value) = arg
                .split_once('=')
                .ok_or_else(|| anyhow!("{flag} needs KEY=VALUE"))?;
            edits.push(Edit::Set { map, key, value });
        }
    }
    for (map, args) in [
        (Map::Labels, request.unset_labels),
        (Map::Environment, request.unset_envs),
    ] {
        edits.extend(args.iter().map(|key| Edit::Unset { map, key }));
    }
    check_keys(&edits)?;
    Ok(edits)
}

fn check_keys(edits: &[Edit<'_>]) -> Result<()> {
    for (index, edit) in edits.iter().enumerate() {
        let (map, key) = map_key(*edit);
        let valid = match map {
            Map::Labels => is_label_key(key),
            Map::Environment => is_variable_name(key),
        };
        // The key of a set comes before its `=`, but an unset's argument may
        // be a whole assignment, so it is never shown.
        match edit {
            Edit::Set { .. } => ensure!(valid, "`{key}` is not a valid {}", kind(map, true)),
            Edit::Unset { .. } => ensure!(
                valid,
                "an argument of {} is not a valid {}",
                unset_flag(map),
                kind(map, true)
            ),
        }
        let Some(other) = edits[..index]
            .iter()
            .find(|other| map_key(**other) == (map, key))
        else {
            continue;
        };
        // Only the key of a set is safe to show.
        let shown = matches!(edit, Edit::Set { .. }) || matches!(other, Edit::Set { .. });
        if shown {
            bail!("{} `{key}` is given more than once", kind(map, false));
        }
        bail!("{} names the same key more than once", unset_flag(map));
    }
    Ok(())
}

fn unset_flag(map: Map) -> &'static str {
    match map {
        Map::Labels => "--unset-label",
        Map::Environment => "--unset-env",
    }
}

fn map_key(edit: Edit<'_>) -> (Map, &str) {
    match edit {
        Edit::Set { map, key, .. } | Edit::Unset { map, key } => (map, key),
    }
}

/// `label` or `variable`, or the name of a valid key of one.
fn kind(map: Map, valid: bool) -> &'static str {
    match (map, valid) {
        (Map::Labels, false) => "label",
        (Map::Environment, false) => "variable",
        (Map::Labels, true) => {
            "label key: start with a letter or digit, then use letters, digits, '.', '-', '_' and '/'"
        }
        (Map::Environment, true) => {
            "variable name: start with a letter or '_', then use letters, digits and '_'"
        }
    }
}

fn is_label_key(key: &str) -> bool {
    key.starts_with(|c: char| c.is_ascii_alphanumeric())
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'/'))
}

fn is_variable_name(key: &str) -> bool {
    key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The service an override changes, with what hints and checks need.
struct Override<'a> {
    stack: &'a Stack,
    config: &'a Config,
    service: &'a Service,
    /// The service's full id, `<stack>/<name>`.
    id: String,
    /// The stack's registered name.
    stack_name: &'a str,
    /// The Compose service the flags write under.
    compose: &'a str,
}

impl Override<'_> {
    fn path(&self) -> PathBuf {
        self.service.dir().join(LOCAL_FILE)
    }

    /// The command that edits the file in the editor, for hints.
    fn editor_hint(&self) -> String {
        format!("holo docker override {}", self.id)
    }

    fn warn_if_disabled(&self) {
        if !self.service.is_enabled() {
            warn!(
                "{} is disabled, so Compose does not load its override; it is checked once the \
                 service is enabled",
                self.id
            );
        }
    }

    fn validate_only(&self, lock: &StackLock) -> Result<()> {
        self.warn_if_disabled();
        Deployment::new(self.stack_name, self.stack, self.config).config_with_lock(lock)
    }

    fn note_apply(&self) {
        note!(
            "run `holo docker up {}` to apply the override of {}",
            self.stack_name,
            self.id
        );
    }

    fn validated_with(&self, lock: &StackLock) -> Result<()> {
        self.validate_only(lock)?;
        self.note_apply();
        Ok(())
    }

    /// Sets and removes entries, then validates, and rolls the change back
    /// when validation fails.
    fn apply_flags(&self, edits: &[Edit<'_>]) -> Result<()> {
        let dir = Dir::open(self.service.dir())?.ok_or_else(|| {
            anyhow!(
                "{} is behind a link, which the flags never write through; edit it with `{}`",
                self.path().display(),
                self.editor_hint()
            )
        })?;
        let old = dir
            .read(LOCAL_FILE)
            .map_err(|err| anyhow!("{err:#}; edit it with `{}`", self.editor_hint()))?;
        let text = match &old {
            Some(old) => std::str::from_utf8(&old.bytes).map_err(|_| {
                anyhow!(
                    "{} is not UTF-8; edit it with `{}`",
                    self.path().display(),
                    self.editor_hint()
                )
            })?,
            None => "",
        };
        let (new, applied) = local_yaml::apply(text, self.compose, edits).map_err(|refused| {
            anyhow!(
                "cannot edit {} line by line ({refused}); edit it with `{}`",
                self.path().display(),
                self.editor_hint()
            )
        })?;
        if new == text {
            self.log(edits, &applied);
            note!("no change to {}", self.path().display());
            return Ok(());
        }
        let lock = StackLock::take(self.config, self.stack_name)?;
        let written = self.publish(&dir, old.as_ref(), &new)?;
        let Err(err) = self.validate_only(&lock) else {
            self.log(edits, &applied);
            if written.is_none() {
                done!("removed {}: nothing was left in it", self.path().display());
            }
            self.note_apply();
            return Ok(());
        };
        let restored = self.restore(&dir, old.as_ref(), written.as_ref());
        // Checking again writes the generated files for the file as it is
        // now, and tells whether the change caused the failure.
        step!("checking the stack again without the change");
        let clean = Deployment::new(self.stack_name, self.stack, self.config)
            .config_with_lock(&lock)
            .is_ok();
        Err(err.context(self.rolled_back(restored, clean)))
    }

    /// Logs what each edit did, naming keys only.
    fn log(&self, edits: &[Edit<'_>], applied: &[Applied]) {
        let id = &self.id;
        // The Compose service, when it is not the one of the directory's name.
        let other = (self.compose != self.service.name()).then_some(self.compose);
        let of = other.map_or_else(|| id.clone(), |compose| format!("{compose} in {id}"));
        let at = other.map_or_else(String::new, |compose| format!(" for {compose}"));
        for (edit, applied) in edits.iter().zip(applied) {
            let (map, key) = map_key(*edit);
            let kind = kind(map, false);
            match applied {
                Applied::Set => done!("set {kind} {key} of {of}"),
                Applied::Same => note!("{kind} {key} of {of} already has that value"),
                Applied::Removed => done!("removed {kind} {key} of {of}"),
                Applied::NotSet => note!("{kind} {key} is not set{at} in {id}/{LOCAL_FILE}"),
            }
        }
    }

    /// The version holo wrote, warning when its directory wasn't synced.
    fn keep(&self, published: Published) -> Version {
        if let Some(err) = published.unsynced {
            warn!(
                "{} is in place, but may not survive a crash: {err:#}",
                self.path().display()
            );
        }
        published.version
    }

    /// Writes `new` over the `old` file, or creates it. Deletes the file
    /// when nothing but blank lines is left in it. Gives the version holo
    /// wrote, or `None` when it deleted the file.
    fn publish(&self, dir: &Dir, old: Option<&Version>, new: &str) -> Result<Option<Version>> {
        let published = match old {
            Some(old) if new.trim().is_empty() => {
                dir.remove(LOCAL_FILE, old)?;
                return Ok(None);
            }
            Some(old) => dir.replace(LOCAL_FILE, old, new.as_bytes())?,
            None => dir.create(LOCAL_FILE, new.as_bytes())?,
        };
        Ok(Some(self.keep(published)))
    }

    /// Puts the override back as it was, unless it changed since holo wrote
    /// or deleted it. A deleted file comes back with its original owner,
    /// group, mode and ACL. Gives whether the restore succeeded.
    fn restore(&self, dir: &Dir, old: Option<&Version>, written: Option<&Version>) -> bool {
        let restored = match (old, written) {
            (Some(old), Some(written)) => dir
                .replace(LOCAL_FILE, written, &old.bytes)
                .map(|published| drop(self.keep(published))),
            (Some(old), None) => dir
                .recreate(LOCAL_FILE, old)
                .map(|published| drop(self.keep(published))),
            (None, Some(written)) => dir.remove(LOCAL_FILE, written),
            (None, None) => Ok(()),
        };
        restored
            .map_err(|err| error!("cannot restore {}: {err:#}", self.path().display()))
            .is_ok()
    }

    /// The error of a failed flag edit, after the rollback: whether the
    /// file was `restored`, and whether the stack is `clean` without the
    /// change.
    fn rolled_back(&self, restored: bool, clean: bool) -> String {
        let path = self.path();
        let config = format!("holo docker config {}", self.stack_name);
        match (restored, clean) {
            (true, true) => format!(
                "the change makes the stack's configuration invalid, so holo left {} as it \
                 was; the flags wrote under the Compose service {}, so if {}/compose.yml \
                 names its service differently, give that name with --compose-service, or \
                 edit the file with `{}`",
                path.display(),
                self.compose,
                self.service.id(),
                self.editor_hint()
            ),
            (true, false) => format!(
                "the stack's configuration is invalid, also without the change; holo left {} \
                 as it was; run `{config}` to see why",
                path.display()
            ),
            (false, _) => format!(
                "the stack's configuration is invalid, and holo could not restore {}; fix \
                 it, then run `{config}`",
                path.display()
            ),
        }
    }

    /// Creates the skeleton in the service directory, opened through any
    /// link, as the editor opens it, and gives that directory and the
    /// skeleton's version. The directory is opened only here, so an existing
    /// file needs no read access to it.
    fn create_skeleton(&self) -> Result<(Dir, Version)> {
        let dir = Dir::open_following(self.service.dir())?;
        let skeleton = local_yaml::skeleton(self.service.name());
        let version = self.keep(dir.create(LOCAL_FILE, skeleton.as_bytes())?);
        Ok((dir, version))
    }

    /// Opens the file in the user's editor, creating a skeleton first when
    /// it is missing, then validates the stack when the file changed.
    fn edit_in_editor(&self) -> Result<()> {
        let path = self.path();
        let before = read_followed(&path)?;
        let created = match before {
            Some(_) => None,
            None => Some(self.create_skeleton()?),
        };
        let (var, editor) = editor();
        debug!("running the editor from {var} on {}", path.display());
        let ran =
            run_editor(&editor, &path).with_context(|| format!("the editor from {var} failed"));
        let after = match ran {
            Ok(()) => read_followed(&path),
            Err(err) => Err(err),
        };
        let after = match after {
            Ok(after) => after,
            Err(err) => {
                remove_skeleton(created.as_ref());
                return Err(err);
            }
        };
        // The path may lead elsewhere now, so it is read again after the
        // skeleton is gone.
        let after = if remove_skeleton(created.as_ref()) {
            read_followed(&path)?
        } else {
            after
        };
        if after == before {
            note!("no change to {}", path.display());
            return Ok(());
        }
        let lock = match StackLock::take(self.config, self.stack_name) {
            Ok(lock) => lock,
            Err(err) if err.is::<StackLockHeld>() => {
                return Err(err.context(format!(
                    "saved {}, but could not validate stack `{}` now; run `holo docker config {}` \
                     when it ends",
                    path.display(),
                    self.stack_name,
                    self.stack_name
                )));
            }
            Err(err) => {
                return Err(err.context(format!(
                    "saved {}, but could not validate stack `{}` because the stack lock could not \
                     be acquired",
                    path.display(),
                    self.stack_name
                )));
            }
        };
        self.validated_with(&lock).with_context(|| {
            format!(
                "the stack's configuration is invalid; fix {} with `{}`, or remove it",
                path.display(),
                self.editor_hint()
            )
        })
    }
}

/// The variable that names the editor, and its value.
fn editor() -> (&'static str, String) {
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
fn run_editor(editor: &str, path: &Path) -> Result<()> {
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

fn signal_shell(child: &Child, signal: Signal) {
    // The child is still unreaped, so its PID cannot be reused.
    if let Err(err) = kill_process(Pid::from_child(child), signal)
        && err != Errno::SRCH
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

/// Removes the skeleton holo `created` while it is still that version.
/// Gives whether it did.
fn remove_skeleton(created: Option<&(Dir, Version)>) -> bool {
    let Some((dir, created)) = created else {
        return false;
    };
    if !dir.is_current(LOCAL_FILE, created) {
        return false;
    }
    dir.remove(LOCAL_FILE, created)
        .map_err(|err| warn!("{err:#}"))
        .is_ok()
}

/// The contents of `path`, following a link, or `None` when nothing is
/// there. A FIFO never blocks the read; another file type is an error.
fn read_followed(path: &Path) -> Result<Option<Vec<u8>>> {
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match sys::openat(CWD, path, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) if fs::symlink_metadata(path).is_err() => return Ok(None),
        Err(Errno::NOENT) => bail!("{} is a link to a missing file", path.display()),
        Err(err) => return Err(io::Error::from(err)).with_context(|| files::cannot_read(path)),
    };
    let meta = file.metadata().with_context(|| files::cannot_read(path))?;
    ensure!(meta.is_file(), "{} is not a regular file", path.display());
    let mut bytes = Vec::new();
    files::read_rest(&file, path, &mut bytes)?;
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request<'a>(labels: &'a [String], envs: &'a [String], unset: &'a [String]) -> Request<'a> {
        Request {
            service: "web",
            labels,
            envs,
            unset_labels: unset,
            unset_envs: &[],
            compose_service: None,
            extra: 0,
        }
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn checks_keys_and_never_shows_a_malformed_argument() {
        let err = edits(&request(&[], &strings(&["example-value"]), &[])).unwrap_err();
        assert_eq!(err.to_string(), "--env needs KEY=VALUE");
        let err = edits(&request(&[], &strings(&["1TZ=UTC"]), &[])).unwrap_err();
        assert!(
            err.to_string()
                .starts_with("`1TZ` is not a valid variable name"),
            "{err}"
        );
        let err = edits(&request(&strings(&["a b=1"]), &[], &[])).unwrap_err();
        assert!(err.to_string().contains("not a valid label key"), "{err}");
        let err = edits(&request(&strings(&["a=1"]), &[], &strings(&["a"]))).unwrap_err();
        assert_eq!(err.to_string(), "label `a` is given more than once");
        let mut unset = request(&[], &[], &[]);
        let assignment = strings(&["A=example-value"]);
        unset.unset_envs = &assignment;
        let err = edits(&unset).unwrap_err();
        assert!(!err.to_string().contains("example-value"), "{err}");
    }

    #[test]
    fn splits_at_the_first_equals_sign() {
        let labels = strings(&["a=b=c", "001=", "x.y/z_-=v"]);
        let envs = strings(&["_A1=x"]);
        let edits = edits(&request(&labels, &envs, &[])).unwrap();
        let Edit::Set { key, value, .. } = edits[0] else {
            panic!("not a set");
        };
        assert_eq!((key, value), ("a", "b=c"));
        assert_eq!(edits.len(), 4);
    }

    #[test]
    fn a_label_and_a_variable_may_share_a_key() {
        assert!(edits(&request(&strings(&["A=1"]), &strings(&["A=1"]), &[])).is_ok());
    }

    #[test]
    fn compose_service_needs_an_edit_flag_and_a_valid_name() {
        let labels = strings(&["a=1"]);
        let mut alone = request(&[], &[], &[]);
        alone.compose_service = Some("dockflare-redis");
        let err = check(&alone).unwrap_err();
        assert_eq!(
            err.to_string(),
            "--compose-service needs --label, --env, --unset-label or --unset-env"
        );
        let mut named = request(&labels, &[], &[]);
        for valid in ["dockflare-redis", "web_1.x", "0"] {
            named.compose_service = Some(valid);
            assert!(check(&named).is_ok(), "{valid}");
        }
        for invalid in ["", "a b", "-x", "a:b", ".x"] {
            named.compose_service = Some(invalid);
            let err = check(&named).unwrap_err();
            assert!(
                err.to_string()
                    .starts_with("--compose-service needs a Compose service name"),
                "{invalid}: {err}"
            );
        }
    }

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
}

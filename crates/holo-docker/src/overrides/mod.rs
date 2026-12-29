//! `holo docker override`: change a service's `compose.local.yml`, with
//! flags that set or remove labels and environment variables, or in the
//! user's editor, then validate the stack as `holo docker config` does.
//!
//! Values may be secrets, so no log line or error holds one, nor a line of
//! the file. A flag edit that fails validation is rolled back.

mod editor;

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use clap::Args;
use holo_config::Config;
use holo_log::{done, note, step};
use rustix::fs::{self as sys, CWD, Mode, OFlags};
use rustix::io::Errno;
use tracing::{debug, error, warn};

use self::editor::{editor, run_editor};
use crate::address::Found;
use crate::deploy::Deployment;
use crate::files::{self, Dir, Published, Version};
use crate::local_yaml::{self, Applied, Edit, Map};
use crate::lock::{StackLock, StackLockHeld};
use crate::stack::{LOCAL_FILE, Service, Stack, check_compose_name};

/// Arguments for `holo docker override`.
#[derive(Debug, Args)]
pub(crate) struct OverrideArgs {
    /// Service: `name` or `stack/name`
    pub(crate) service: String,
    /// Set a label in compose.local.yml (repeatable)
    #[arg(long = "label", value_name = "KEY=VALUE", allow_hyphen_values = true)]
    labels: Vec<String>,
    /// Set an environment variable in compose.local.yml (repeatable)
    #[arg(long = "env", value_name = "KEY=VALUE", allow_hyphen_values = true)]
    envs: Vec<String>,
    /// Remove a label from compose.local.yml; one that compose.yml sets stays (repeatable)
    #[arg(long = "unset-label", value_name = "KEY", allow_hyphen_values = true)]
    unset_labels: Vec<String>,
    /// Remove a variable from compose.local.yml; one that compose.yml sets stays (repeatable)
    #[arg(long = "unset-env", value_name = "KEY", allow_hyphen_values = true)]
    unset_envs: Vec<String>,
    /// Write the flags under this Compose service of the directory,
    /// such as a template's helper service (default: the service's name)
    #[arg(long = "compose-service", value_name = "NAME")]
    compose_service: Option<String>,
    /// Taken here so that a stray argument, which may be a value, is
    /// never shown in clap's error
    #[arg(hide = true, trailing_var_arg = true, allow_hyphen_values = true)]
    extra: Vec<String>,
}

/// Checks the arguments of `holo docker override`, before holo selects a
/// stack or reads any of its files. Fails for a stray argument, a malformed
/// one, an invalid key, or a key given twice, and never shows a value.
/// Returns the edits the flags ask for.
pub(crate) fn check(args: &OverrideArgs) -> Result<Vec<Edit<'_>>> {
    // clap would show a stray argument, which may be a value.
    ensure!(
        args.extra.is_empty(),
        "holo docker override takes one service; give each value as KEY=VALUE"
    );
    let edits = edits(args)?;
    if let Some(name) = args.compose_service.as_deref() {
        ensure!(
            !edits.is_empty(),
            "--compose-service needs --label, --env, --unset-label or --unset-env"
        );
        check_compose_name(name)?;
    }
    Ok(edits)
}

/// Runs `holo docker override` on the service that `args` names,
/// `found` in a registered stack, with the `edits` that [`check`] returned
/// for it.
pub(crate) fn run(
    found: &Found,
    config: &Config,
    args: &OverrideArgs,
    edits: &[Edit<'_>],
) -> Result<()> {
    let target = Override {
        stack: &found.stack,
        config,
        id: found.id(),
        stack_name: &found.stack_name,
        compose: args
            .compose_service
            .as_deref()
            .unwrap_or(found.service.name()),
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
fn edits(args: &OverrideArgs) -> Result<Vec<Edit<'_>>> {
    let mut edits = Vec::new();
    for (map, flag, items) in [
        (Map::Labels, "--label", &args.labels),
        (Map::Environment, "--env", &args.envs),
    ] {
        for arg in items {
            // An argument that starts with `-` looks like a mistyped flag,
            // and its key may be a value.
            ensure!(!arg.starts_with('-'), "{flag} needs KEY=VALUE, not a flag");
            let (key, value) = arg
                .split_once('=')
                .ok_or_else(|| anyhow!("{flag} needs KEY=VALUE"))?;
            edits.push(Edit::Set { map, key, value });
        }
    }
    for (map, items) in [
        (Map::Labels, &args.unset_labels),
        (Map::Environment, &args.unset_envs),
    ] {
        edits.extend(items.iter().map(|key| Edit::Unset { map, key }));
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

const FOLLOW_OPEN_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

/// The contents of `path`, following a link, or `None` when nothing is
/// there. A FIFO never blocks the read; another file type is an error.
fn read_followed(path: &Path) -> Result<Option<Vec<u8>>> {
    let file = match sys::openat(CWD, path, FOLLOW_OPEN_FLAGS, Mode::empty()) {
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

    fn args(labels: &[&str], envs: &[&str], unset: &[&str]) -> OverrideArgs {
        OverrideArgs {
            service: "web".to_owned(),
            labels: strings(labels),
            envs: strings(envs),
            unset_labels: strings(unset),
            unset_envs: Vec::new(),
            compose_service: None,
            extra: Vec::new(),
        }
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn checks_keys_and_never_shows_a_malformed_argument() {
        let err = edits(&args(&[], &["example-value"], &[])).unwrap_err();
        assert_eq!(err.to_string(), "--env needs KEY=VALUE");
        let err = edits(&args(&[], &["1TZ=UTC"], &[])).unwrap_err();
        assert!(
            err.to_string()
                .starts_with("`1TZ` is not a valid variable name"),
            "{err}"
        );
        let err = edits(&args(&["a b=1"], &[], &[])).unwrap_err();
        assert!(err.to_string().contains("not a valid label key"), "{err}");
        let err = edits(&args(&["a=1"], &[], &["a"])).unwrap_err();
        assert_eq!(err.to_string(), "label `a` is given more than once");
        let mut unset = args(&[], &[], &[]);
        unset.unset_envs = strings(&["A=example-value"]);
        let err = edits(&unset).unwrap_err();
        assert!(!err.to_string().contains("example-value"), "{err}");
    }

    #[test]
    fn splits_at_the_first_equals_sign() {
        let opts = args(&["a=b=c", "001=", "x.y/z_-=v"], &["_A1=x"], &[]);
        let edits = edits(&opts).unwrap();
        let Edit::Set { key, value, .. } = edits[0] else {
            panic!("not a set");
        };
        assert_eq!((key, value), ("a", "b=c"));
        assert_eq!(edits.len(), 4);
    }

    #[test]
    fn a_label_and_a_variable_may_share_a_key() {
        assert!(edits(&args(&["A=1"], &["A=1"], &[])).is_ok());
    }

    #[test]
    fn compose_service_needs_an_edit_flag_and_a_valid_name() {
        let mut alone = args(&[], &[], &[]);
        alone.compose_service = Some("dockflare-redis".to_owned());
        let err = check(&alone).unwrap_err();
        assert_eq!(
            err.to_string(),
            "--compose-service needs --label, --env, --unset-label or --unset-env"
        );
        let mut named = args(&["a=1"], &[], &[]);
        for valid in ["dockflare-redis", "web_1.x", "0"] {
            named.compose_service = Some(valid.to_owned());
            assert!(check(&named).is_ok(), "{valid}");
        }
        for invalid in ["", "a b", "-x", "a:b", ".x"] {
            named.compose_service = Some(invalid.to_owned());
            let err = check(&named).unwrap_err();
            assert!(
                err.to_string()
                    .starts_with("--compose-service needs a Compose service name"),
                "{invalid}: {err}"
            );
        }
    }

    #[test]
    fn edit_in_editor_distinguishes_lock_errors_from_held_stack_lock() {
        const CHILD_ENV: &str = "HOLO_TEST_OVERRIDE_LOCK_CHILD";
        const TEST: &str =
            "overrides::tests::edit_in_editor_distinguishes_lock_errors_from_held_stack_lock";
        if std::env::var_os(CHILD_ENV).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST, "--test-threads=1"])
                .env(CHILD_ENV, "1")
                .env("VISUAL", "sh -c 'echo \"# edited\" >> \"$1\"' _")
                .env_remove("EDITOR")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "override lock probe failed: {stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let tmp = tempfile::tempdir().unwrap();
        let conf_dir = tmp.path().join("conf");
        let stack_dir = tmp.path().join("apps");
        fs::create_dir_all(&conf_dir).unwrap();
        fs::create_dir_all(stack_dir.join("web")).unwrap();
        fs::write(stack_dir.join("web/compose.yml"), "services: {}\n").unwrap();
        let mut config = Config::load_from(conf_dir.join("config.toml"), |_| None).unwrap();
        config.add_stack("apps", &stack_dir).unwrap();
        // Block lock directory creation with a regular file (ENOTDIR, not StackLockHeld).
        fs::write(conf_dir.join("locks"), "").unwrap();

        let stack = Stack::open(&stack_dir).unwrap();
        let service = stack.services().unwrap().remove(0);
        let target = Override {
            config: &config,
            stack_name: "apps",
            stack: &stack,
            service: &service,
            id: "apps/web".to_owned(),
            compose: "web",
        };
        let err = format!("{:#}", target.edit_in_editor().unwrap_err());
        assert!(
            err.contains("because the stack lock could not be acquired")
                && !err.contains("when it ends"),
            "{err}"
        );
    }

    struct ReapedChild(Option<std::process::Child>);

    impl Drop for ReapedChild {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    fn wait_bounded(
        child: std::process::Child,
        timeout: std::time::Duration,
    ) -> std::process::Output {
        let mut guard = ReapedChild(Some(child));
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let done = guard.0.as_mut().unwrap().try_wait().unwrap().is_some();
            if done {
                return guard.0.take().unwrap().wait_with_output().unwrap();
            }
            assert!(
                std::time::Instant::now() < deadline,
                "child probe timed out (blocked on FIFO)"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn read_followed_rejects_fifo_without_blocking() {
        const FIFO_ENV: &str = "HOLO_TEST_OVERRIDE_FIFO";
        const TEST: &str = "overrides::tests::read_followed_rejects_fifo_without_blocking";
        if let Some(path) = std::env::var_os(FIFO_ENV) {
            let err = read_followed(Path::new(&path)).unwrap_err().to_string();
            assert!(err.contains("is not a regular file"), "{err}");
            return;
        }

        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("compose.local.yml");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success(), "mkfifo failed: {status}");

        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--test-threads=1"])
            .env(FIFO_ENV, &fifo)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let output = wait_bounded(child, std::time::Duration::from_secs(5));
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "FIFO probe failed ({:?}):\nstdout: {stdout}\nstderr: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

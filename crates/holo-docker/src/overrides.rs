//! `holo docker override`: change a service's `compose.local.yml`, with
//! flags that set or remove labels and environment variables, or in the
//! user's editor, then validate the stack as `holo docker config` does.
//!
//! Values may be secrets, so no log line or error holds one, nor a line of
//! the file. A flag edit that fails validation is rolled back.

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, Result, anyhow, ensure};
use holo_config::Config;
use rustix::fs::{self as sys, CWD, Mode, OFlags};
use rustix::io::Errno;
use tracing::{debug, error, info, warn};

use crate::compose;
use crate::deploy::Deployment;
use crate::files::{self, Dir, Published, Version};
use crate::ingress;
use crate::labels;
use crate::local_yaml::{self, Applied, Edit, Map};
use crate::stack::{LOCAL_FILE, Service, Stack};

/// What the user asked `override` to do.
pub(crate) struct Request<'a> {
    /// The service name or `group/name` id.
    pub(crate) service: &'a str,
    /// `--label KEY=VALUE`, as given.
    pub(crate) labels: &'a [String],
    /// `--env KEY=VALUE`, as given.
    pub(crate) envs: &'a [String],
    pub(crate) unset_labels: &'a [String],
    pub(crate) unset_envs: &'a [String],
    /// The stack option to repeat in hints, such as `--stack home `.
    pub(crate) option: String,
}

/// Runs `holo docker override` on `stack`.
pub(crate) fn run(stack: &Stack, config: &Config, request: &Request<'_>) -> Result<()> {
    let edits = edits(request)?;
    let service = stack.find(request.service)?;
    let target = Override {
        stack,
        config,
        id: service.id(),
        option: &request.option,
        service: &service,
    };
    if edits.is_empty() {
        target.edit_in_editor()
    } else {
        target.apply_flags(&edits)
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
        ensure!(valid, "`{key}` is not a valid {}", kind(map, true));
        let twice = edits[..index]
            .iter()
            .any(|other| map_key(*other) == (map, key));
        ensure!(
            !twice,
            "{} `{key}` is given more than once",
            kind(map, false)
        );
    }
    Ok(())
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
    id: String,
    option: &'a str,
}

impl Override<'_> {
    fn path(&self) -> PathBuf {
        self.service.dir().join(LOCAL_FILE)
    }

    /// The command that edits the file in the editor, for hints.
    fn editor_hint(&self) -> String {
        format!("holo docker {}override {}", self.option, self.id)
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

    fn validated(&self) -> Result<()> {
        self.warn_if_disabled();
        Deployment::new(self.stack, self.config).config()?;
        info!(
            "run `holo docker {}up` to apply the override of {}",
            self.option, self.id
        );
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
        let (new, applied) =
            local_yaml::apply(text, self.service.name(), edits).map_err(|refused| {
                anyhow!(
                    "cannot edit {} line by line ({refused}); edit it with `{}`",
                    self.path().display(),
                    self.editor_hint()
                )
            })?;
        self.log(edits, &applied);
        if new == text {
            info!("no change to {}", self.path().display());
            return Ok(());
        }
        let snapshot = Snapshot::take(self.stack)?;
        let published = match &old {
            Some(old) => dir.replace(LOCAL_FILE, old, new.as_bytes())?,
            None => dir.create(LOCAL_FILE, new.as_bytes())?,
        };
        let written = self.keep(published);
        self.validated().map_err(|err| {
            let failed = self.roll_back(&dir, old.as_ref(), &written, snapshot);
            err.context(self.rolled_back(&failed))
        })
    }

    /// Logs what each edit did, naming keys only.
    fn log(&self, edits: &[Edit<'_>], applied: &[Applied]) {
        for (edit, applied) in edits.iter().zip(applied) {
            let (map, key) = map_key(*edit);
            let (kind, id) = (kind(map, false), &self.id);
            match applied {
                Applied::Set => info!("set {kind} {key} of {id}"),
                Applied::Same => info!("{kind} {key} of {id} already has that value"),
                Applied::Removed => info!("removed {kind} {key} of {id}"),
                Applied::NotSet => info!("{kind} {key} is not set in {id}/{LOCAL_FILE}"),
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

    /// Puts the override and the generated files back, going on after a
    /// failed step. Gives the files it could not restore.
    fn roll_back(
        &self,
        dir: &Dir,
        old: Option<&Version>,
        written: &Version,
        snapshot: Snapshot,
    ) -> Vec<PathBuf> {
        let file = match old {
            Some(old) => dir
                .replace(LOCAL_FILE, written, &old.bytes)
                .map(|published| drop(self.keep(published))),
            None => dir.remove(LOCAL_FILE, written),
        };
        let mut failed = Vec::new();
        if let Err(err) = file {
            error!("cannot restore {}: {err:#}", self.path().display());
            failed.push(self.path());
        }
        failed.extend(snapshot.restore());
        failed
    }

    fn rolled_back(&self, failed: &[PathBuf]) -> String {
        if failed.is_empty() {
            return format!(
                "the stack's configuration is invalid, so holo left {} as it was; the flags \
                 write under the Compose service {}, so if {}/compose.yml names its service \
                 differently, edit the file with `{}`",
                self.path().display(),
                self.service.name(),
                self.id,
                self.editor_hint()
            );
        }
        let names: Vec<String> = failed
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        format!(
            "the stack's configuration is invalid, and holo could not restore {}; fix them, \
             then run `holo docker {}config`",
            names.join(", "),
            self.option
        )
    }

    /// Opens the file in the user's editor, creating a skeleton first when
    /// it is missing, then validates the stack when the file changed.
    fn edit_in_editor(&self) -> Result<()> {
        let path = self.path();
        let before = read_followed(&path)?;
        let created = match before {
            Some(_) => None,
            None => Some(create_skeleton(&path, self.service.name())?),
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
                remove_unchanged(created.as_ref(), &path);
                return Err(err);
            }
        };
        if remove_unchanged(created.as_ref(), &path) || after == before {
            info!("no change to {}", path.display());
            return Ok(());
        }
        self.validated().with_context(|| {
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
    for var in ["VISUAL", "EDITOR"] {
        if let Some(value) = env::var_os(var).filter(|value| !value.is_empty()) {
            return (var, value.to_string_lossy().into_owned());
        }
    }
    ("the fallback", "vi".to_owned())
}

/// Runs `editor`, which is shell text, on `path`, with the terminal.
fn run_editor(editor: &str, path: &Path) -> Result<()> {
    let status = Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(path)
        .status()
        .context("cannot start sh")?;
    ensure!(status.success(), "it exited with {status}");
    Ok(())
}

/// The skeleton holo created: its file identity and contents.
struct Created {
    id: (u64, u64),
    bytes: Vec<u8>,
}

fn create_skeleton(path: &Path, service: &str) -> Result<Created> {
    let bytes = local_yaml::skeleton(service).into_bytes();
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("cannot create {}", path.display()))?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .with_context(|| format!("failed to write {}", path.display()))?;
    let meta = file.metadata().with_context(|| files::cannot_read(path))?;
    Ok(Created {
        id: (meta.dev(), meta.ino()),
        bytes,
    })
}

/// Removes the skeleton holo created when it is still the same file with
/// the same contents. Gives whether it did.
fn remove_unchanged(created: Option<&Created>, path: &Path) -> bool {
    let Some(created) = created else {
        return false;
    };
    let same = fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_file() && (meta.dev(), meta.ino()) == created.id)
        && fs::read(path).is_ok_and(|bytes| bytes == created.bytes);
    same && fs::remove_file(path).is_ok()
}

/// The contents of `path`, following a link, or `None` when nothing is
/// there. A FIFO never blocks the read; another file type is an error.
fn read_followed(path: &Path) -> Result<Option<Vec<u8>>> {
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match sys::openat(CWD, path, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return Ok(None),
        Err(err) => return Err(io::Error::from(err)).with_context(|| files::cannot_read(path)),
    };
    let meta = file.metadata().with_context(|| files::cannot_read(path))?;
    ensure!(meta.is_file(), "{} is not a regular file", path.display());
    let mut bytes = Vec::new();
    files::read_rest(&file, path, &mut bytes)?;
    Ok(Some(bytes))
}

/// The generated files of a stack as they were: each one's contents, or
/// `None` when it was missing.
struct Snapshot {
    files: Vec<(PathBuf, Option<String>)>,
}

impl Snapshot {
    fn take(stack: &Stack) -> Result<Self> {
        let mut files = Vec::new();
        for name in [compose::AUTO_FILE, labels::FILE, ingress::FILE] {
            let path = stack.root().join(name);
            let contents = match fs::read_to_string(&path) {
                Ok(contents) => Some(contents),
                Err(err) if err.kind() == ErrorKind::NotFound => None,
                Err(err) => return Err(err).with_context(|| files::cannot_read(&path)),
            };
            files.push((path, contents));
        }
        Ok(Self { files })
    }

    /// Puts each file back, and gives those it could not.
    fn restore(self) -> Vec<PathBuf> {
        let mut failed = Vec::new();
        for (path, contents) in self.files {
            let restored = match &contents {
                Some(contents) => files::write_atomic(&path, contents),
                None => match fs::remove_file(&path) {
                    Err(err) if err.kind() != ErrorKind::NotFound => {
                        Err(err).with_context(|| format!("failed to remove {}", path.display()))
                    }
                    _ => Ok(()),
                },
            };
            if let Err(err) = restored {
                error!("cannot restore {}: {err:#}", path.display());
                failed.push(path);
            }
        }
        failed
    }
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
            option: String::new(),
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
}

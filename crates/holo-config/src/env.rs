//! Variables stored with `holo env`: key settings for stacks, such as a
//! tunnel token, kept in `env.toml` next to the config file.
//!
//! Values are secrets. They never appear in errors, logs or `Debug` output;
//! only [`mask`]ed forms do. The file is written with mode 0600.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use tracing::{debug, warn};

/// File name of the store, in the config file's directory.
pub(crate) const FILE_NAME: &str = "env.toml";

/// Prefixes a stored name may not start with: they belong to holo's own
/// preferences, to Compose and Docker, or change how processes start.
const RESERVED_PREFIXES: [&str; 6] = ["HOLO_", "COMPOSE_", "DOCKER_", "BUILDKIT_", "LC_", "LD_"];

/// Names a stored variable may not have.
const RESERVED_NAMES: [&str; 11] = [
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "PWD", "TMPDIR", "LANG", "TERM", "BASH_ENV", "ENV",
];

/// What a masked value shows in place of its middle.
const STARS: &str = "********";

/// Counter that keeps temporary file names unique within one process.
static TEMP_COUNTER: AtomicU32 = AtomicU32::new(0);

/// The path of `env.toml` for the config file at `config_path`: the same
/// directory, as given, without resolving symlinks.
///
/// # Errors
///
/// Returns an error when the config file itself is named `env.toml`, since
/// preferences and secrets must not share one file.
pub(crate) fn path_for(config_path: &Path) -> Result<PathBuf> {
    ensure!(
        config_path.file_name().is_none_or(|name| name != FILE_NAME),
        "the config file cannot be named {FILE_NAME}, which holds the variables of `holo env`; \
         rename {}",
        config_path.display()
    );
    let dir = config_path.parent().unwrap_or_else(|| Path::new(""));
    Ok(dir.join(FILE_NAME))
}

/// Checks `name` against the name rule and the reserved names. The error
/// never repeats the name, which may be a value typed in the wrong place.
///
/// # Errors
///
/// Returns an error that names the broken rule.
pub(crate) fn check_name(name: &str) -> Result<()> {
    let mut chars = name.chars();
    let valid = chars
        .next()
        .is_some_and(|c| c.is_ascii_uppercase() || c == '_')
        && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    ensure!(
        valid,
        "a variable name must start with an uppercase letter or `_` and hold only uppercase \
         letters, digits and `_`"
    );
    if name.starts_with("HOLO_") {
        bail!("names starting with `HOLO_` are reserved for preferences; use `holo config`");
    }
    if let Some(prefix) = RESERVED_PREFIXES.iter().find(|p| name.starts_with(*p)) {
        bail!("names starting with `{prefix}` are reserved");
    }
    if let Some(reserved) = RESERVED_NAMES.iter().find(|n| **n == name) {
        bail!("`{reserved}` is reserved");
    }
    Ok(())
}

/// Shows `value` masked: its first character, eight `*` and its last
/// character, or only eight `*` for a value of eight characters or fewer.
/// Control characters are escaped, so the result stays on one line.
#[must_use]
pub fn mask(value: &str) -> String {
    if value.chars().count() <= STARS.len() {
        return STARS.to_owned();
    }
    let mut chars = value.chars();
    let first = chars.next().map(char::escape_debug);
    let last = chars.next_back().map(char::escape_debug);
    let show = |c: Option<std::char::EscapeDebug>| c.map(|c| c.to_string()).unwrap_or_default();
    format!("{}{STARS}{}", show(first), show(last))
}

/// The value to show for the variable `name` in logs: `HOLO_*` preferences
/// as they are, every other variable masked.
#[must_use]
pub fn shown(name: &str, value: &str) -> String {
    if name.starts_with("HOLO_") {
        value.to_owned()
    } else {
        mask(value)
    }
}

/// The stored variables and the file they live in.
pub(crate) struct Store {
    path: PathBuf,
    values: BTreeMap<String, String>,
}

impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let masked: BTreeMap<&str, String> = self
            .values
            .iter()
            .map(|(name, value)| (name.as_str(), mask(value)))
            .collect();
        f.debug_struct("Store")
            .field("path", &self.path)
            .field("values", &masked)
            .finish()
    }
}

impl Store {
    /// Loads the store at `path`; a missing file stores nothing. Warns when
    /// other users can read the file.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read, is not TOML, or holds
    /// an invalid name, a value that is not a string, or a NUL character.
    pub(crate) fn load(path: PathBuf) -> Result<Self> {
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(err) => {
                return Err(err).with_context(|| format!("failed to read {}", path.display()));
            }
        };
        warn_if_readable(&path);
        let values = parse(&text).with_context(|| format!("invalid {}", path.display()))?;
        debug!(
            "loaded {} variable(s) from {}",
            values.len(),
            path.display()
        );
        Ok(Self { path, values })
    }

    /// File the variables are loaded from and saved to.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The stored value of `name`.
    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    /// Every stored variable, sorted by name.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.values
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }

    /// Stores `value` as `name` after checking both.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid name, an empty value, or a value with
    /// a NUL character.
    pub(crate) fn set(&mut self, name: &str, value: &str) -> Result<()> {
        check_name(name)?;
        ensure!(
            !value.is_empty(),
            "the value is empty; use `holo env unset {name}` to remove a variable"
        );
        check_value(name, value)?;
        self.values.insert(name.to_owned(), value.to_owned());
        Ok(())
    }

    /// Removes `name`. Returns whether it was stored.
    pub(crate) fn unset(&mut self, name: &str) -> bool {
        self.values.remove(name).is_some()
    }

    /// Writes the variables to [`Store::path`] atomically, through a new
    /// temporary file with mode 0600.
    ///
    /// # Errors
    ///
    /// Returns an error when the file or its directory cannot be written.
    pub(crate) fn save(&self) -> Result<()> {
        let text = toml::to_string(&self.values).context("failed to render the variables")?;
        write_private(&self.path, &text)
    }
}

/// Parses the file's text. Errors never quote the text, which holds secrets.
fn parse(text: &str) -> Result<BTreeMap<String, String>> {
    let table: toml::Table = toml::from_str(text).map_err(|err| {
        let line = err.span().map_or(1, |span| line_of(text, span.start));
        anyhow!("invalid TOML at line {line}")
    })?;
    table
        .into_iter()
        .map(|(name, value)| {
            check_name(&name).context("the file holds an invalid variable name")?;
            let toml::Value::String(value) = value else {
                bail!("`{name}` must be a string");
            };
            check_value(&name, &value)?;
            Ok((name, value))
        })
        .collect()
}

/// The 1-based line of the byte `offset` in `text`.
fn line_of(text: &str, offset: usize) -> usize {
    text.char_indices()
        .take_while(|(index, _)| *index < offset)
        .filter(|(_, c)| *c == '\n')
        .count()
        + 1
}

/// A process environment cannot carry a NUL character.
fn check_value(name: &str, value: &str) -> Result<()> {
    ensure!(
        !value.contains('\0'),
        "the value of `{name}` holds a NUL character"
    );
    Ok(())
}

/// Writes `text` to `path` through a new temporary file in the same
/// directory, created with mode 0600, then renames it over `path`.
/// `create_new` never opens an existing file or follows a symlink.
fn write_private(path: &Path, text: &str) -> Result<()> {
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty());
    if let Some(dir) = dir {
        fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    }
    let (tmp, file) = create_temp(path)?;
    let written = write_new(file, &tmp, text).and_then(|()| {
        fs::rename(&tmp, path).with_context(|| format!("failed to replace {}", path.display()))
    });
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// Creates a new `.env.toml.<pid>.<n>.tmp` next to `path`, skipping names
/// that a stale file already holds.
fn create_temp(path: &Path) -> Result<(PathBuf, fs::File)> {
    const ATTEMPTS: u32 = 100;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    private_mode(&mut options);
    for _ in 0..ATTEMPTS {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_file_name(format!(".{FILE_NAME}.{}.{n}.tmp", std::process::id()));
        match options.open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(err).with_context(|| format!("failed to create {}", tmp.display()));
            }
        }
    }
    bail!(
        "failed to create a temporary file next to {}",
        path.display()
    )
}

fn write_new(mut file: fs::File, tmp: &Path, text: &str) -> Result<()> {
    restrict(&file).with_context(|| format!("failed to restrict {}", tmp.display()))?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .with_context(|| format!("failed to write {}", tmp.display()))
}

#[cfg(unix)]
fn private_mode(options: &mut fs::OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt as _;
    options.mode(0o600);
}

#[cfg(not(unix))]
fn private_mode(_options: &mut fs::OpenOptions) {}

/// Sets mode 0600 explicitly, so the umask cannot matter.
#[cfg(unix)]
fn restrict(file: &fs::File) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    file.set_permissions(fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict(_file: &fs::File) -> std::io::Result<()> {
    Ok(())
}

/// Warns when group or other users can read or write `path`.
#[cfg(unix)]
fn warn_if_readable(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.permissions().mode() & 0o077 != 0 {
        warn!(
            "other users can read {}; run `chmod 600 {}`",
            path.display(),
            path.display()
        );
    }
}

#[cfg(not(unix))]
fn warn_if_readable(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn store(text: &str) -> (TempDir, Result<Store>) {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join(FILE_NAME);
        fs::write(&path, text).unwrap();
        let store = Store::load(path);
        (tmp, store)
    }

    #[test]
    fn path_is_next_to_the_config_file() {
        let cases = [
            ("/etc/holo/config.toml", "/etc/holo/env.toml"),
            ("holo.toml", "env.toml"),
            ("conf/holo.toml", "conf/env.toml"),
        ];
        for (config, env) in cases {
            assert_eq!(path_for(Path::new(config)).unwrap(), Path::new(env));
        }
        let err = path_for(Path::new("/etc/holo/env.toml")).unwrap_err();
        assert!(
            err.to_string().contains("cannot be named env.toml"),
            "{err}"
        );
    }

    #[test]
    fn checks_names_without_repeating_them() {
        for name in ["TUNNEL_TOKEN", "_X", "A1"] {
            check_name(name).unwrap();
        }
        let cases = [
            ("tunnel_token", "uppercase"),
            ("1A", "uppercase"),
            ("", "uppercase"),
            ("A-B", "uppercase"),
            ("HOLO_DATA_DIR", "holo config"),
            ("COMPOSE_PROJECT_NAME", "`COMPOSE_`"),
            ("LD_PRELOAD", "`LD_`"),
            ("PATH", "`PATH` is reserved"),
            ("BASH_ENV", "`BASH_ENV` is reserved"),
        ];
        for (name, expected) in cases {
            let err = check_name(name).unwrap_err().to_string();
            assert!(err.contains(expected), "{name}: {err}");
        }
        let err = check_name("s3cr3t-value").unwrap_err().to_string();
        assert!(!err.contains("s3cr3t"), "{err}");
    }

    #[test]
    fn masks_values() {
        let cases = [
            ("abc123xyz", "a********z"),
            ("12345678", "********"),
            ("1", "********"),
            ("", "********"),
            ("ébcdefghí", "é********í"),
            ("abcdefghi\n", "a********\\n"),
        ];
        for (value, expected) in cases {
            assert_eq!(mask(value), expected, "{value:?}");
        }
        assert_eq!(shown("HOLO_DATA_DIR", "/opt"), "/opt");
        assert_eq!(shown("TUNNEL_TOKEN", "abc123xyz"), "a********z");
    }

    #[test]
    fn set_save_and_reload() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("nested/env.toml");
        let mut store = Store::load(path.clone()).unwrap();
        assert_eq!(store.iter().count(), 0);
        store.set("TUNNEL_TOKEN", "abc\"123\nxyz").unwrap();
        store.set("PIN", "1234").unwrap();
        store.save().unwrap();

        let store = Store::load(path).unwrap();
        assert_eq!(store.get("TUNNEL_TOKEN"), Some("abc\"123\nxyz"));
        let names: Vec<_> = store.iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["PIN", "TUNNEL_TOKEN"]);
    }

    #[test]
    fn refuses_empty_and_nul_values() {
        let tmp = TempDir::new().unwrap();
        let mut store = Store::load(tmp.path().join(FILE_NAME)).unwrap();
        let err = store.set("A", "").unwrap_err().to_string();
        assert!(err.contains("holo env unset A"), "{err}");
        let err = store.set("A", "x\0y").unwrap_err().to_string();
        assert!(err.contains("NUL"), "{err}");
        assert!(!store.unset("A"));
    }

    #[cfg(unix)]
    #[test]
    fn saves_with_mode_0600_over_stale_files_and_symlinks() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join(FILE_NAME);
        // A stale temporary file with the next name and a wide mode.
        let next = TEMP_COUNTER.load(Ordering::Relaxed);
        let stale = tmp
            .path()
            .join(format!(".{FILE_NAME}.{}.{next}.tmp", std::process::id()));
        fs::write(&stale, "OLD = \"x\"").unwrap();
        fs::set_permissions(&stale, fs::Permissions::from_mode(0o644)).unwrap();
        // env.toml as a symlink to a file elsewhere.
        let target = tmp.path().join("target.toml");
        fs::write(&target, "").unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();

        let mut store = Store::load(path.clone()).unwrap();
        store.set("A", "value").unwrap();
        store.save().unwrap();

        let meta = fs::symlink_metadata(&path).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read_to_string(&target).unwrap(), "");
        assert_eq!(fs::read_to_string(&stale).unwrap(), "OLD = \"x\"");
    }

    #[cfg(unix)]
    #[test]
    fn warns_about_a_readable_file() {
        // The warning itself goes to tracing; this checks the file still loads.
        use std::os::unix::fs::PermissionsExt as _;
        let (tmp, _) = store("A = \"value\"\n");
        let path = tmp.path().join(FILE_NAME);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(Store::load(path).unwrap().get("A"), Some("value"));
    }

    #[test]
    fn errors_never_show_the_file() {
        let cases = [
            ("A = \"ok\"\nB = s3cr3t\n", "line 2"),
            ("A = 42\n", "`A` must be a string"),
            ("s3cr3t = \"x\"\n", "invalid variable name"),
            ("A = \"s3cr3t\\u0000\"\n", "NUL"),
        ];
        for (text, expected) in cases {
            let (_tmp, result) = store(text);
            let err = format!("{:#}", result.unwrap_err());
            assert!(err.contains(expected), "{text}: {err}");
            assert!(!err.contains("s3cr3t"), "{text}: {err}");
        }
    }

    #[test]
    fn debug_masks_values() {
        let (_tmp, result) = store("TUNNEL_TOKEN = \"abc123xyz\"\n");
        let debug = format!("{:?}", result.unwrap());
        assert!(debug.contains("a********z"), "{debug}");
        assert!(!debug.contains("abc123xyz"), "{debug}");
    }
}

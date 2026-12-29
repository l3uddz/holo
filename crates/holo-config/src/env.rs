//! Variables stored with `holo env`: key settings for stacks, such as a
//! tunnel token, kept in `env.toml` next to the config file.
//!
//! Values are secrets. They never appear in errors, logs or `Debug` output;
//! only [`mask`]ed forms do. The file is written with mode 0600.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use tracing::{debug, warn};

use crate::file::read_or_empty;
use crate::save;

/// File name of the store, in the config file's directory.
pub const FILE_NAME: &str = "env.toml";

/// Prefixes a stored name may not start with: they belong to holo's own
/// preferences, to Compose and Docker, or change how processes start.
const RESERVED_PREFIXES: [&str; 6] = ["HOLO_", "COMPOSE_", "DOCKER_", "BUILDKIT_", "LC_", "LD_"];

/// Names a stored variable may not have.
const RESERVED_NAMES: [&str; 11] = [
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "PWD", "TMPDIR", "LANG", "TERM", "BASH_ENV", "ENV",
];

/// What a masked value shows in place of its middle.
const STARS: &str = "********";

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
    let show = |c: Option<std::char::EscapeDebug>| c.map_or_default(|c| c.to_string());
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

pub use holo_log::mask_in_text;

pub(super) struct VariableValues(BTreeMap<String, String>);

impl VariableValues {
    pub(super) fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &str> {
        self.0.values().map(String::as_str)
    }

    pub(super) fn sync(&mut self, store: &Store, env: impl Fn(&str) -> Option<String>) {
        self.0.retain(|name, _| store.get(name).is_some());
        for (name, _) in store.iter() {
            if !self.0.contains_key(name)
                && let Some(value) = env(name).filter(|value| !value.is_empty())
            {
                debug!("{name} in the environment overrides the stored variable");
                self.0.insert(name.to_owned(), value);
            }
        }
    }
}

impl FromIterator<(String, String)> for VariableValues {
    fn from_iter<T: IntoIterator<Item = (String, String)>>(entries: T) -> Self {
        Self(entries.into_iter().collect())
    }
}

impl fmt::Debug for VariableValues {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.0.iter().map(|(name, value)| (name, mask(value))))
            .finish()
    }
}

/// The stored variables and the file they live in.
#[derive(Debug)]
pub(crate) struct Store {
    path: PathBuf,
    values: VariableValues,
}

impl Store {
    /// Loads the store at `path`; a missing file stores nothing. Warns when
    /// other users can read the file, masking any stored values in the path.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read, is not TOML, or holds
    /// an invalid name, a value that is not a string, or a NUL character.
    #[cfg(test)]
    pub(crate) fn load(path: PathBuf) -> Result<Self> {
        let store = Self::read(path)?;
        let secrets: Vec<&str> = store.values.values().collect();
        warn_if_readable(&store.path, &secrets);
        Ok(store)
    }

    /// Loads the store at `path` as [`Store::read`] does, without emitting the
    /// debug load line yet so callers can mask with overrides too.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read, is not TOML, or holds
    /// an invalid name, a value that is not a string, or a NUL character.
    pub(crate) fn read_quiet(path: PathBuf) -> Result<Self> {
        let text = read_or_empty(&path)?;
        let values = parse(&text).with_context(|| format!("invalid {}", path.display()))?;
        Ok(Self { path, values })
    }

    /// Loads the store at `path`, masking any stored values in the debug path.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read, is not TOML, or holds
    /// an invalid name, a value that is not a string, or a NUL character.
    pub(crate) fn read(path: PathBuf) -> Result<Self> {
        let store = Self::read_quiet(path)?;
        let secrets: Vec<&str> = store.values.values().collect();
        let masked_path = mask_in_text(&store.path.display().to_string(), &secrets);
        debug!(
            "loaded {} variable(s) from {masked_path}",
            store.values.0.len()
        );
        Ok(store)
    }

    /// Number of stored variables.
    pub(crate) fn len(&self) -> usize {
        self.values.0.len()
    }

    /// File the variables are loaded from and saved to.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The stored value of `name`.
    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name)
    }

    /// Every stored variable, sorted by name.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.values
            .0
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
        check_variable(name, value)?;
        self.values.0.insert(name.to_owned(), value.to_owned());
        Ok(())
    }

    /// Removes `name`. Returns whether it was stored.
    pub(crate) fn unset(&mut self, name: &str) -> bool {
        self.values.0.remove(name).is_some()
    }

    /// Writes the variables to [`Store::path`] atomically, through a new
    /// temporary file with mode 0600.
    ///
    /// # Errors
    ///
    /// Returns an error when the file or its directory cannot be written.
    pub(crate) fn save(&self) -> Result<()> {
        let text = toml::to_string(&self.values.0).context("failed to render the variables")?;
        save::replace(&self.path, &text, save::Mode::Private)
    }
}

/// Checks a name and a value to store: a valid name, and a value that is not
/// empty and holds no NUL character. Errors never contain the value.
///
/// # Errors
///
/// Returns an error that names the broken rule.
pub(crate) fn check_variable(name: &str, value: &str) -> Result<()> {
    check_name(name)?;
    ensure!(
        !value.is_empty(),
        "the value is empty; use `holo env unset {name}` to remove a variable"
    );
    check_value(name, value)
}

/// Parses the file's text. Errors never quote the text, which holds secrets.
fn parse(text: &str) -> Result<VariableValues> {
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

/// Warns when group or other users can read or write `path`.
pub(crate) fn warn_if_readable(path: &Path, secrets: &[&str]) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.permissions().mode() & 0o077 != 0 {
        let shown = mask_in_text(&path.display().to_string(), secrets);
        warn!("other users can read {shown}; run `chmod 600 {shown}`");
    }
}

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

    #[cfg(unix)]
    #[test]
    fn dangling_env_link_names_the_path() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join(FILE_NAME);
        std::os::unix::fs::symlink("missing.toml", &path).unwrap();

        assert_eq!(
            Store::read(path.clone()).unwrap_err().to_string(),
            format!(
                "{} is a link to a missing target, so holo cannot read it; mount its target or remove the link",
                path.display()
            )
        );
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

    proptest::proptest! {
        #[test]
        fn proptest_short_unicode_values_stay_completely_hidden(value in "(?s).{0,8}") {
            assert_eq!(mask(&value), "********");
        }

        #[test]
        fn proptest_long_values_only_show_escaped_endpoints(
            first in proptest::char::any(), middle in "(?s).{7,32}", last in proptest::char::any(),
        ) {
            let masked = mask(&format!("{first}{middle}{last}"));
            assert_eq!(masked, format!("{}********{}", first.escape_debug(), last.escape_debug()));
            assert!(!masked.contains(char::is_control));
        }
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
        let next = holo_sys::fs::next_temp_counter();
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

    #[test]
    fn masks_embedded_and_overlapping_secrets() {
        assert_eq!(
            mask_in_text("/a/secret123/cache", &["secret123"]),
            "/a/********/cache"
        );
        assert_eq!(
            mask_in_text("prefix-abcd-suffix", &["abc", "bcd", ""]),
            "prefix-********-suffix"
        );
        assert_eq!(mask_in_text("/cache/", &[]), "/cache/");
    }

    #[test]
    fn store_len_tracks_added_and_removed_variables() {
        let tmp = TempDir::new().unwrap();
        let mut store = Store::load(tmp.path().join(FILE_NAME)).unwrap();
        assert_eq!(store.len(), 0);
        store.set("A", "1").unwrap();
        assert_eq!(store.len(), 1);
        store.set("B", "2").unwrap();
        assert_eq!(store.len(), 2);
        assert!(store.unset("A"));
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn line_of_counts_newlines_strictly_before_offset() {
        assert_eq!(line_of("a\nb\nc", 0), 1);
        assert_eq!(line_of("a\nb\nc", 1), 1);
        assert_eq!(line_of("a\nb\nc", 2), 2);
        assert_eq!(line_of("a\nb\nc", 3), 2);
        assert_eq!(line_of("a\nb\nc", 4), 3);
    }
}

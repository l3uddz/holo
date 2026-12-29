//! The config file: location, parsing and rendering.
//!
//! The file holds one `key = "value"` line per preference and an optional
//! `[stacks]` table of registered Docker stacks (`name = "/path"`).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};

use crate::key::Key;
use crate::save;

/// Table of registered stacks.
const STACKS: &str = "stacks";

/// Everything the file stores.
#[derive(Debug, Default)]
pub(crate) struct Contents {
    pub(crate) values: BTreeMap<Key, String>,
    pub(crate) stacks: BTreeMap<String, PathBuf>,
}

/// Reads `path`; a missing file is empty.
pub(crate) fn read(path: &Path) -> Result<Contents> {
    let text = read_or_empty(path)?;
    parse(&text).with_context(|| format!("invalid config {}", path.display()))
}

/// Reads a UTF-8 file. An absent file gives an empty string.
///
/// # Errors
///
/// Returns an error if the path is a link to a missing target or the file
/// cannot be read.
pub fn read_or_empty(path: &Path) -> Result<String> {
    let err = match fs::read_to_string(path) {
        Ok(text) => return Ok(text),
        Err(err) => err,
    };
    if err.kind() == ErrorKind::NotFound {
        return classify_missing_file(path, err, fs::symlink_metadata(path));
    }
    Err(err).with_context(|| format!("failed to read {}", path.display()))
}

fn classify_missing_file(
    path: &Path,
    read_err: io::Error,
    meta: io::Result<fs::Metadata>,
) -> Result<String> {
    match meta {
        Ok(meta) if meta.is_symlink() => Err(dangling_link_error(path, "read it")),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(err).with_context(|| format!("failed to check {}", path.display())),
        Ok(_) => Err(read_err).with_context(|| format!("failed to read {}", path.display())),
    }
}

/// Builds the error for a link to a missing target.
/// Use `what` to describe what holo cannot do, such as `"read it"`.
#[must_use]
pub fn dangling_link_error(path: &Path, what: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "{} is a link to a missing target, so holo cannot {what}; mount its target or remove the link",
        path.display()
    )
}

/// Writes `contents` to `path` atomically, through a new temporary file and
/// a rename.
pub(crate) fn write(path: &Path, contents: &Contents) -> Result<()> {
    save::replace(path, &render(contents)?, save::Mode::Default)
}

fn parse(text: &str) -> Result<Contents> {
    let table: toml::Table = toml::from_str(text)?;
    let mut contents = Contents::default();
    for (name, value) in table {
        if name == STACKS {
            contents.stacks = parse_stacks(value)?;
            continue;
        }
        let key = Key::from_name(&name).with_context(|| format!("unknown key `{name}`"))?;
        let value = scalar(&name, value)?;
        key.validate(&value)?;
        contents.values.insert(key, value);
    }
    Ok(contents)
}

fn scalar(name: &str, value: toml::Value) -> Result<String> {
    match value {
        toml::Value::String(value) => Ok(value),
        toml::Value::Integer(value) => Ok(value.to_string()),
        other => bail!("`{name}` must be a string, not {}", other.type_str()),
    }
}

fn parse_stacks(value: toml::Value) -> Result<BTreeMap<String, PathBuf>> {
    let toml::Value::Table(table) = value else {
        bail!("`{STACKS}` must be a table of name = \"/path\"");
    };
    let mut stacks = BTreeMap::new();
    for (name, path) in table {
        let toml::Value::String(path) = path else {
            bail!(
                "`{STACKS}.{name}` must be a string, not {}",
                path.type_str()
            );
        };
        let path = PathBuf::from(path);
        validate_stack(&name, &path)?;
        check_unique(&stacks, &name, &path)?;
        stacks.insert(name, path);
    }
    Ok(stacks)
}

pub(crate) fn check_stack_name_free(stacks: &BTreeMap<String, PathBuf>, name: &str) -> Result<()> {
    ensure!(
        !stacks.contains_key(name),
        "a stack named `{name}` is already registered"
    );
    Ok(())
}

/// Fails when `path`, or its directory name, is already used by another
/// stack. Compose names a project after its directory, so two stacks with
/// the same directory name would remove each other's containers.
pub(crate) fn check_unique(
    stacks: &BTreeMap<String, PathBuf>,
    name: &str,
    path: &Path,
) -> Result<()> {
    for (other, other_path) in stacks {
        ensure!(
            other_path != path,
            "{} is already registered as `{other}`",
            path.display()
        );
        ensure!(
            other_path.file_name() != path.file_name(),
            "stack `{name}` ({}) and stack `{other}` ({}) would both be Compose project `{}`; \
             rename one directory",
            path.display(),
            other_path.display(),
            path.file_name().unwrap_or_default().to_string_lossy()
        );
    }
    Ok(())
}

/// Checks a stack registration: a simple name and an absolute UTF-8 path
/// with a directory name.
pub(crate) fn validate_stack(name: &str, path: &Path) -> Result<()> {
    ensure!(
        crate::is_stack_name(name),
        "stack name `{name}` must start with a letter or digit and contain only letters, \
         digits, '_', '.' and '-'"
    );
    ensure!(path.is_absolute(), "stack `{name}` path must be absolute");
    ensure!(
        path.components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_))),
        "stack `{name}` path must not contain `..`"
    );
    ensure!(
        path.file_name().is_some(),
        "stack `{name}` path cannot be the filesystem root (`/`)"
    );
    ensure!(path.to_str().is_some(), "stack `{name}` path must be UTF-8");
    Ok(())
}

fn render(contents: &Contents) -> Result<String> {
    let mut table = toml::Table::new();
    for (key, value) in &contents.values {
        table.insert(key.name().to_owned(), value.clone().into());
    }
    if !contents.stacks.is_empty() {
        let stacks: toml::Table = contents
            .stacks
            .iter()
            .map(|(name, path)| (name.clone(), path.display().to_string().into()))
            .collect();
        table.insert(STACKS.to_owned(), stacks.into());
    }
    toml::to_string(&table).context("failed to serialize config")
}

/// `$HOLO_CONFIG`, else `$XDG_CONFIG_HOME/holo/config.toml` (when
/// `XDG_CONFIG_HOME` is absolute), else `$HOME/.config/holo/config.toml`.
///
/// # Errors
///
/// Returns an error when none of those variables is set.
pub(crate) fn default_path(var: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf> {
    if let Some(path) = var("HOLO_CONFIG").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    let base = holo_sys::xdg::config_home(var)
        .context("cannot locate the config file: set HOLO_CONFIG or HOME")?;
    Ok(base.join("holo").join("config.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn absent_config_is_empty() {
        let tmp = TempDir::new().unwrap();
        let contents = read(&tmp.path().join("config.toml")).unwrap();
        assert!(contents.values.is_empty());
        assert!(contents.stacks.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn dangling_config_link_names_the_path() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("config.toml");
        std::os::unix::fs::symlink("missing.toml", &path).unwrap();

        assert_eq!(
            read(&path).unwrap_err().to_string(),
            format!(
                "{} is a link to a missing target, so holo cannot read it; mount its target or remove the link",
                path.display()
            )
        );
    }

    #[test]
    fn default_path_precedence() {
        let vars = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| OsString::from(value))
            }
        };
        assert_eq!(
            default_path(vars(&[("HOLO_CONFIG", "/x.toml"), ("HOME", "/h")])).unwrap(),
            PathBuf::from("/x.toml")
        );
        assert_eq!(
            default_path(vars(&[("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/h")])).unwrap(),
            PathBuf::from("/xdg/holo/config.toml")
        );
        assert_eq!(
            default_path(vars(&[("XDG_CONFIG_HOME", ""), ("HOME", "/h")])).unwrap(),
            PathBuf::from("/h/.config/holo/config.toml")
        );
        assert_eq!(
            default_path(vars(&[("XDG_CONFIG_HOME", "relative/cfg"), ("HOME", "/h")])).unwrap(),
            PathBuf::from("/h/.config/holo/config.toml")
        );
        assert_eq!(
            default_path(vars(&[("HOME", "relhome")])).unwrap(),
            PathBuf::from("relhome/.config/holo/config.toml")
        );
        assert!(default_path(vars(&[("HOME", "")])).is_err());
        assert!(default_path(vars(&[("XDG_CONFIG_HOME", "relative/cfg")])).is_err());
        assert!(default_path(vars(&[])).is_err());
    }

    #[test]
    fn round_trips_values_and_stacks() {
        let text = "data_dir = \"/srv\"\n\n[stacks]\nedge = \"/srv/stacks/edge\"\n";
        let contents = parse(text).unwrap();
        assert_eq!(
            contents.values.get(&Key::DataDir).map(String::as_str),
            Some("/srv")
        );
        assert_eq!(contents.stacks["edge"], PathBuf::from("/srv/stacks/edge"));
        assert_eq!(render(&contents).unwrap(), text);
    }

    proptest::proptest! {
        #[test]
        fn proptest_config_preserves_every_stack_with_quoted_paths_and_dotted_names(
            names in proptest::collection::btree_set("app\\.[a-z0-9_.-]{1,10}", 1..8),
            directory in "[a-zA-Z0-9 _.'\"\\\\$#é界-]{0,24}",
        ) {
            let mut contents = Contents::default();
            for name in names {
                let path = PathBuf::from(format!("/srv/stacks {directory}/{name}"));
                contents.stacks.insert(name, path);
            }
            let loaded = parse(&render(&contents).unwrap()).unwrap();
            assert_eq!(loaded.stacks, contents.stacks);
        }
    }

    #[test]
    fn round_trips_dotted_names_and_unusual_paths() {
        let mut contents = Contents::default();
        contents.values.insert(Key::Uid, "1000".to_owned());
        contents.stacks.insert(
            "prod.eu".to_owned(),
            PathBuf::from("/srv/my \"stacks\"/prod.eu"),
        );
        let reparsed = parse(&render(&contents).unwrap()).unwrap();
        assert_eq!(reparsed.stacks, contents.stacks);
        assert_eq!(reparsed.values, contents.values);
    }

    #[test]
    fn stack_paths_must_be_strings() {
        let err = parse("[stacks]\nedge = 1\n").unwrap_err().to_string();
        assert!(
            err.contains("`stacks.edge` must be a string, not integer"),
            "{err}"
        );
    }

    #[test]
    fn rejects_invalid_stacks() {
        for text in [
            "stacks = \"x\"\n",
            "[stacks]\nedge = \"relative\"\n",
            "[stacks]\n\"-bad\" = \"/srv\"\n",
            "[stacks]\nedge = 1\n",
            "[stacks]\na = \"/srv/edge\"\nb = \"/srv/edge\"\n",
            "[stacks]\na = \"/srv/a/prod\"\nb = \"/srv/b/prod\"\n",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn stack_paths_refuse_parent_components() {
        let err = parse("[stacks]\nedge = \"/srv/x/../edge\"\n").unwrap_err();
        assert_eq!(err.to_string(), "stack `edge` path must not contain `..`");
    }

    #[test]
    fn classify_missing_file_distinguishes_absent_raced_regular_and_inspect_errors() {
        let tmp = TempDir::new().unwrap();
        let regular = tmp.path().join("config.toml");
        fs::write(&regular, "").unwrap();
        let regular_meta = fs::symlink_metadata(&regular);
        let read_err = || io::Error::new(ErrorKind::NotFound, "gone");

        let raced = classify_missing_file(&regular, read_err(), regular_meta).unwrap_err();
        assert!(format!("{raced:#}").contains("failed to read"), "{raced:#}");

        let missing = tmp.path().join("absent.toml");
        assert_eq!(
            classify_missing_file(&missing, read_err(), fs::symlink_metadata(&missing)).unwrap(),
            ""
        );

        let denied = classify_missing_file(
            &missing,
            read_err(),
            Err(io::Error::new(ErrorKind::PermissionDenied, "denied")),
        )
        .unwrap_err();
        assert!(
            format!("{denied:#}").contains("failed to check"),
            "{denied:#}"
        );
    }
}

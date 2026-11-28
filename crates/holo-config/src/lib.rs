//! Host preferences for holo.
//!
//! Preferences live in a TOML file (see [`default_path`]) and are exported to
//! `docker` and to plugins as `HOLO_*` variables, so Compose files and stack
//! `.env` files can use them, for example `PUBLIC_DOMAIN=${HOLO_PUBLIC_DOMAIN}`.
//! A `HOLO_*` variable already set in the environment overrides the file.

mod key;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use tracing::{debug, info, warn};

pub use crate::key::Key;

/// Where a key's effective value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A `HOLO_*` environment variable.
    Env,
    /// The config file.
    File,
    /// The key's built-in default.
    Default,
}

/// Loaded preferences: the file's values plus environment overrides.
#[derive(Debug)]
pub struct Config {
    path: PathBuf,
    values: BTreeMap<Key, String>,
    overrides: BTreeMap<Key, String>,
}

impl Config {
    /// Loads the file at [`default_path`], with overrides from the process
    /// environment.
    ///
    /// # Errors
    ///
    /// Returns an error when the path cannot be determined, or the file or an
    /// override is invalid.
    pub fn load() -> Result<Self> {
        let path = default_path(|name| std::env::var_os(name))?;
        Self::load_from(path, |name| std::env::var(name).ok())
    }

    /// Loads `path` (a missing file is an empty configuration) and takes
    /// overrides from non-empty `HOLO_*` variables returned by `env`.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read, is not TOML, or holds
    /// unknown keys or invalid values, or when an override is invalid.
    pub fn load_from(path: PathBuf, env: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == ErrorKind::NotFound => String::new(),
            Err(err) => {
                return Err(err).with_context(|| format!("failed to read {}", path.display()));
            }
        };
        let values = parse(&text).with_context(|| format!("invalid config {}", path.display()))?;
        debug!(
            "loaded {} preference(s) from {}",
            values.len(),
            path.display()
        );
        let mut overrides = BTreeMap::new();
        for key in Key::ALL {
            let var = key.env_var();
            if let Some(value) = env(&var).filter(|value| !value.is_empty()) {
                key.validate(&value)
                    .with_context(|| format!("invalid {var}"))?;
                debug!("{var} overrides {}", key.name());
                overrides.insert(key, value);
            }
        }
        Ok(Self {
            path,
            values,
            overrides,
        })
    }

    /// File the configuration is loaded from and saved to.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The effective value of `key`: its override, else the file, else its default.
    #[must_use]
    pub fn get(&self, key: Key) -> Option<&str> {
        self.lookup(key).map(|(value, _)| value)
    }

    /// Where the effective value of `key` comes from, if it has one.
    #[must_use]
    pub fn source(&self, key: Key) -> Option<Source> {
        self.lookup(key).map(|(_, source)| source)
    }

    fn lookup(&self, key: Key) -> Option<(&str, Source)> {
        if let Some(value) = self.overrides.get(&key) {
            return Some((value, Source::Env));
        }
        if let Some(value) = self.values.get(&key) {
            return Some((value, Source::File));
        }
        key.default_value().map(|value| (value, Source::Default))
    }

    /// Sets `key` in the file after validating `value`.
    ///
    /// # Errors
    ///
    /// Returns an error when the value is invalid for the key.
    pub fn set(&mut self, key: Key, value: &str) -> Result<()> {
        key.validate(value)?;
        self.values.insert(key, value.to_owned());
        Ok(())
    }

    /// Removes `key` from the file. Returns whether it was set there.
    pub fn unset(&mut self, key: Key) -> bool {
        self.values.remove(&key).is_some()
    }

    /// Writes the file's values (not overrides) to [`Config::path`],
    /// atomically via a temporary file and rename.
    ///
    /// # Errors
    ///
    /// Returns an error when the file or its directory cannot be written.
    pub fn save(&self) -> Result<()> {
        if let Some(dir) = self.path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            fs::create_dir_all(dir)
                .with_context(|| format!("failed to create {}", dir.display()))?;
        }
        let table: BTreeMap<&str, &str> = self
            .values
            .iter()
            .map(|(key, value)| (key.name(), value.as_str()))
            .collect();
        let text = toml::to_string(&table).context("failed to serialize config")?;
        let mut tmp = self.path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        fs::write(&tmp, text).with_context(|| format!("failed to write {}", tmp.display()))?;
        fs::rename(&tmp, &self.path)
            .with_context(|| format!("failed to replace {}", self.path.display()))
    }

    /// Host directory for persistent app data.
    #[must_use]
    pub fn data_dir(&self) -> PathBuf {
        PathBuf::from(self.get(Key::DataDir).unwrap_or_default())
    }

    /// Docker network that stack containers join.
    #[must_use]
    pub fn docker_network(&self) -> &str {
        self.get(Key::DockerNetwork).unwrap_or_default()
    }

    /// `HOLO_*` variables with every effective value, for child processes.
    #[must_use]
    pub fn exports(&self) -> Vec<(String, String)> {
        Key::ALL
            .into_iter()
            .filter_map(|key| Some((key.env_var(), self.get(key)?.to_owned())))
            .collect()
    }
}

fn parse(text: &str) -> Result<BTreeMap<Key, String>> {
    let table: toml::Table = toml::from_str(text)?;
    table
        .into_iter()
        .map(|(name, value)| {
            let key = Key::from_name(&name).with_context(|| format!("unknown key `{name}`"))?;
            let value = match value {
                toml::Value::String(value) => value,
                toml::Value::Integer(value) => value.to_string(),
                other => bail!("`{name}` must be a string, not {}", other.type_str()),
            };
            key.validate(&value)?;
            Ok((key, value))
        })
        .collect()
}

/// `$HOLO_CONFIG`, else `$XDG_CONFIG_HOME/holo/config.toml`, else
/// `$HOME/.config/holo/config.toml`.
///
/// # Errors
///
/// Returns an error when none of those variables is set.
pub fn default_path(var: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf> {
    let non_empty = |name: &str| {
        var(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    if let Some(path) = non_empty("HOLO_CONFIG") {
        return Ok(path);
    }
    let base = non_empty("XDG_CONFIG_HOME")
        .or_else(|| non_empty("HOME").map(|home| home.join(".config")))
        .context("cannot locate the config file: set HOLO_CONFIG or HOME")?;
    Ok(base.join("holo").join("config.toml"))
}

/// Arguments for `holo config`.
#[derive(Debug, Args)]
pub struct ConfigArgs {
    #[command(subcommand)]
    command: Option<ConfigCommand>,
}

#[derive(Debug, Subcommand)]
enum ConfigCommand {
    /// Show every key, its variable and its value (default)
    List,
    /// Print a key's value
    Get {
        /// Key to read
        key: Key,
    },
    /// Set a key
    Set {
        /// Key to set
        key: Key,
        /// New value
        value: String,
    },
    /// Remove a key, restoring its default
    Unset {
        /// Key to remove
        key: Key,
    },
    /// Print the config file path
    Path,
}

/// Runs a `holo config` subcommand against `config`.
///
/// # Errors
///
/// Returns an error when a value is invalid or unset, or the file cannot be saved.
pub fn run(args: &ConfigArgs, mut config: Config) -> Result<()> {
    let mut out = io::stdout().lock();
    match args.command.as_ref().unwrap_or(&ConfigCommand::List) {
        ConfigCommand::List => list(&config, &mut out)?,
        ConfigCommand::Get { key } => {
            let value = config
                .get(*key)
                .with_context(|| format!("`{}` is not set", key.name()))?;
            writeln!(out, "{value}")?;
        }
        ConfigCommand::Set { key, value } => {
            config.set(*key, value)?;
            config.save()?;
            info!(
                "set {} = {value} in {}",
                key.name(),
                config.path().display()
            );
            warn_if_overridden(&config, *key);
        }
        ConfigCommand::Unset { key } => {
            if config.unset(*key) {
                config.save()?;
                info!("unset {} in {}", key.name(), config.path().display());
            } else {
                info!("{} was not set in {}", key.name(), config.path().display());
            }
            warn_if_overridden(&config, *key);
        }
        ConfigCommand::Path => writeln!(out, "{}", config.path().display())?,
    }
    Ok(())
}

/// Prints a table of every key, its variable and its effective value. Column
/// widths follow the longest key and variable names.
fn list(config: &Config, out: &mut impl io::Write) -> Result<()> {
    const GUTTER: usize = 2;
    let key_width = Key::ALL
        .iter()
        .map(|key| key.name().len())
        .max()
        .unwrap_or(0)
        + GUTTER;
    let var_width = Key::ALL
        .iter()
        .map(|key| key.env_var().len())
        .max()
        .unwrap_or(0)
        + GUTTER;

    for key in Key::ALL {
        let value = match config.lookup(key) {
            Some((value, Source::File)) => value.to_owned(),
            Some((value, Source::Default)) => format!("{value} (default)"),
            Some((value, Source::Env)) => format!("{value} (from {})", key.env_var()),
            None => "(unset)".to_owned(),
        };
        writeln!(
            out,
            "{:<key_width$}{:<var_width$}{value}",
            key.name(),
            key.env_var()
        )?;
    }
    Ok(())
}

fn warn_if_overridden(config: &Config, key: Key) {
    if config.source(key) == Some(Source::Env) {
        warn!(
            "{} is set in the environment and overrides the file",
            key.env_var()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn config_file(text: &str) -> (TempDir, PathBuf) {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("holo/config.toml");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        (tmp, path)
    }

    #[test]
    fn missing_file_uses_defaults() {
        let tmp = TempDir::new().unwrap();
        let config = Config::load_from(tmp.path().join("absent.toml"), no_env).unwrap();
        assert_eq!(config.data_dir(), PathBuf::from("/opt"));
        assert_eq!(config.source(Key::DataDir), Some(Source::Default));
        assert_eq!(config.docker_network(), "holo");
        assert_eq!(config.source(Key::DockerNetwork), Some(Source::Default));
        assert_eq!(config.get(Key::PublicDomain), None);
    }

    #[test]
    fn set_save_and_reload() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("nested/config.toml");
        let mut config = Config::load_from(path.clone(), no_env).unwrap();
        config.set(Key::PublicDomain, "example.com").unwrap();
        config.set(Key::DataDir, "/srv").unwrap();
        assert!(config.set(Key::PublicIp, "nope").is_err());
        config.save().unwrap();

        let reloaded = Config::load_from(path.clone(), no_env).unwrap();
        assert_eq!(reloaded.get(Key::PublicDomain), Some("example.com"));
        assert_eq!(reloaded.data_dir(), PathBuf::from("/srv"));
    }

    #[test]
    fn accepts_integers_and_rejects_unknown_or_invalid_keys() {
        let (_tmp, path) = config_file("uid = 1000\n");
        let config = Config::load_from(path, no_env).unwrap();
        assert_eq!(config.get(Key::Uid), Some("1000"));
        let (_tmp, path) = config_file("nope = \"x\"\n");
        let err = format!("{:#}", Config::load_from(path, no_env).unwrap_err());
        assert!(err.contains("unknown key `nope`"), "{err}");
        let (_tmp, path) = config_file("public_ip = \"x\"\n");
        assert!(Config::load_from(path, no_env).is_err());
        let (_tmp, path) = config_file("uid = true\n");
        assert!(Config::load_from(path, no_env).is_err());
    }

    #[test]
    fn environment_overrides_file_and_default() {
        let (_tmp, path) = config_file("public_domain = \"file.example\"\nuid = 1000\n");
        let env = |name: &str| match name {
            "HOLO_DATA_DIR" => Some("/srv".to_owned()),
            "HOLO_PUBLIC_DOMAIN" => Some("env.example".to_owned()),
            "HOLO_UID" => Some(String::new()),
            _ => None,
        };
        let config = Config::load_from(path, env).unwrap();
        assert_eq!(config.data_dir(), PathBuf::from("/srv"));
        assert_eq!(config.source(Key::PublicDomain), Some(Source::Env));
        // An empty variable does not override.
        assert_eq!(config.source(Key::Uid), Some(Source::File));
        assert_eq!(config.source(Key::PublicIp), None);
        assert_eq!(
            config.exports(),
            [
                ("HOLO_DATA_DIR".to_owned(), "/srv".to_owned()),
                ("HOLO_DOCKER_NETWORK".to_owned(), "holo".to_owned()),
                ("HOLO_PUBLIC_DOMAIN".to_owned(), "env.example".to_owned()),
                ("HOLO_UID".to_owned(), "1000".to_owned()),
            ]
        );
    }

    #[test]
    fn invalid_override_is_an_error() {
        let tmp = TempDir::new().unwrap();
        let env = |name: &str| (name == "HOLO_PUBLIC_IP").then(|| "nope".to_owned());
        let err = Config::load_from(tmp.path().join("c.toml"), env).unwrap_err();
        assert!(
            format!("{err:#}").contains("invalid HOLO_PUBLIC_IP"),
            "{err:#}"
        );
    }

    #[test]
    fn save_does_not_persist_overrides_or_leave_temp_files() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("c.toml");
        let env = |name: &str| (name == "HOLO_HOSTNAME").then(|| "env-host".to_owned());
        let mut config = Config::load_from(path.clone(), env).unwrap();
        config.set(Key::Uid, "1000").unwrap();
        config.save().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "uid = \"1000\"\n");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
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
        assert!(default_path(vars(&[])).is_err());
    }
}

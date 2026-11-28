//! Host preferences for holo.
//!
//! Preferences live in a TOML file (see [`default_path`]) and are exported to
//! `docker` and to plugins as `HOLO_*` variables, so Compose files and stack
//! `.env` files can use them, for example `PUBLIC_DOMAIN=${HOLO_PUBLIC_DOMAIN}`.

mod key;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use tracing::{debug, info};

pub use crate::key::Key;

/// Loaded preferences and the file they belong to.
#[derive(Debug)]
pub struct Config {
    path: PathBuf,
    values: BTreeMap<Key, String>,
}

impl Config {
    /// Loads the file at [`default_path`].
    ///
    /// # Errors
    ///
    /// Returns an error when the path cannot be determined or the file is invalid.
    pub fn load() -> Result<Self> {
        Self::load_from(default_path(|name| std::env::var_os(name))?)
    }

    /// Loads `path`; a missing file is an empty configuration.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read, is not TOML, or holds
    /// unknown keys or invalid values.
    pub fn load_from(path: PathBuf) -> Result<Self> {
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
        Ok(Self { path, values })
    }

    /// File the configuration is loaded from and saved to.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The value set for `key`, or its default.
    #[must_use]
    pub fn get(&self, key: Key) -> Option<&str> {
        self.values
            .get(&key)
            .map(String::as_str)
            .or_else(|| key.default_value())
    }

    /// Whether `key` is set explicitly rather than defaulted.
    #[must_use]
    pub fn is_set(&self, key: Key) -> bool {
        self.values.contains_key(&key)
    }

    /// Sets `key` after validating `value`.
    ///
    /// # Errors
    ///
    /// Returns an error when the value is invalid for the key.
    pub fn set(&mut self, key: Key, value: &str) -> Result<()> {
        key.validate(value)?;
        self.values.insert(key, value.to_owned());
        Ok(())
    }

    /// Removes `key`. Returns whether it was set.
    pub fn unset(&mut self, key: Key) -> bool {
        self.values.remove(&key).is_some()
    }

    /// Writes the configuration to [`Config::path`].
    ///
    /// # Errors
    ///
    /// Returns an error when the file or its directory cannot be written.
    pub fn save(&self) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)
                .with_context(|| format!("failed to create {}", dir.display()))?;
        }
        let table: BTreeMap<&str, &str> = self
            .values
            .iter()
            .map(|(key, value)| (key.name(), value.as_str()))
            .collect();
        let text = toml::to_string(&table).context("failed to serialize config")?;
        fs::write(&self.path, text)
            .with_context(|| format!("failed to write {}", self.path.display()))
    }

    /// Host directory for persistent app data.
    #[must_use]
    pub fn data_dir(&self) -> PathBuf {
        PathBuf::from(self.get(Key::DataDir).unwrap_or_default())
    }

    /// `HOLO_*` variables for child processes. A variable already present in
    /// the environment (`is_set`) is left alone, so it overrides the file.
    #[must_use]
    pub fn env(&self, is_set: impl Fn(&str) -> bool) -> Vec<(String, String)> {
        Key::ALL
            .into_iter()
            .filter_map(|key| Some((key.env_var(), self.get(key)?.to_owned())))
            .filter(|(name, _)| !is_set(name))
            .collect()
    }

    /// [`Config::env`] against the current process environment.
    #[must_use]
    pub fn process_env(&self) -> Vec<(String, String)> {
        self.env(|name| std::env::var_os(name).is_some())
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
        ConfigCommand::List => {
            for key in Key::ALL {
                let value = match (config.get(key), config.is_set(key)) {
                    (Some(value), true) => value.to_owned(),
                    (Some(value), false) => format!("{value} (default)"),
                    (None, _) => "(unset)".to_owned(),
                };
                writeln!(out, "{:<14} {:<19} {value}", key.name(), key.env_var())?;
            }
        }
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
        }
        ConfigCommand::Unset { key } => {
            if config.unset(*key) {
                config.save()?;
                info!("unset {} in {}", key.name(), config.path().display());
            } else {
                info!("{} was not set", key.name());
            }
        }
        ConfigCommand::Path => writeln!(out, "{}", config.path().display())?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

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
        let config = Config::load_from(tmp.path().join("absent.toml")).unwrap();
        assert_eq!(config.data_dir(), PathBuf::from("/opt"));
        assert!(!config.is_set(Key::DataDir));
        assert_eq!(config.get(Key::PublicDomain), None);
    }

    #[test]
    fn set_save_and_reload() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("nested/config.toml");
        let mut config = Config::load_from(path.clone()).unwrap();
        config.set(Key::PublicDomain, "example.com").unwrap();
        config.set(Key::DataDir, "/srv").unwrap();
        assert!(config.set(Key::PublicIp, "nope").is_err());
        config.save().unwrap();

        let reloaded = Config::load_from(path).unwrap();
        assert_eq!(reloaded.get(Key::PublicDomain), Some("example.com"));
        assert_eq!(reloaded.data_dir(), PathBuf::from("/srv"));
    }

    #[test]
    fn accepts_integers_and_rejects_unknown_or_invalid_keys() {
        let (_tmp, path) = config_file("uid = 1000\n");
        assert_eq!(Config::load_from(path).unwrap().get(Key::Uid), Some("1000"));
        let (_tmp, path) = config_file("nope = \"x\"\n");
        let err = format!("{:#}", Config::load_from(path).unwrap_err());
        assert!(err.contains("unknown key `nope`"), "{err}");
        let (_tmp, path) = config_file("public_ip = \"x\"\n");
        assert!(Config::load_from(path).is_err());
        let (_tmp, path) = config_file("uid = true\n");
        assert!(Config::load_from(path).is_err());
    }

    #[test]
    fn env_exports_set_and_default_values_unless_overridden() {
        let tmp = TempDir::new().unwrap();
        let mut config = Config::load_from(tmp.path().join("c.toml")).unwrap();
        config.set(Key::PublicDomain, "example.com").unwrap();
        config.set(Key::Uid, "1000").unwrap();
        let env = config.env(|name| name == "HOLO_UID");
        assert_eq!(
            env,
            [
                ("HOLO_DATA_DIR".to_owned(), "/opt".to_owned()),
                ("HOLO_PUBLIC_DOMAIN".to_owned(), "example.com".to_owned()),
            ]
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
        assert!(default_path(vars(&[])).is_err());
    }
}

//! Host preferences for holo.
//!
//! Preferences live in a TOML file (see [`default_path`]) and are exported to
//! `docker` and to plugins as `HOLO_*` variables, so Compose files and stack
//! `.env` files can use them, for example `PUBLIC_DOMAIN=${HOLO_PUBLIC_DOMAIN}`.
//! A `HOLO_*` variable already set in the environment overrides the file. The
//! file also records registered Docker stacks.

mod cli;
mod env;
mod file;
mod key;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use tracing::debug;

pub use crate::cli::{ConfigArgs, run};
pub use crate::env::{mask, shown};
pub use crate::file::default_path;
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
    stacks: BTreeMap<String, PathBuf>,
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
        let file::Contents { values, stacks } = file::read(&path)?;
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
            stacks,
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

    pub(crate) fn lookup(&self, key: Key) -> Option<(&str, Source)> {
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

    /// Writes the file's values and stacks (not overrides) to
    /// [`Config::path`], atomically.
    ///
    /// # Errors
    ///
    /// Returns an error when the file or its directory cannot be written.
    pub fn save(&self) -> Result<()> {
        let contents = file::Contents {
            values: self.values.clone(),
            stacks: self.stacks.clone(),
        };
        file::write(&self.path, &contents)
    }

    /// Registered Docker stacks by name.
    #[must_use]
    pub fn stacks(&self) -> &BTreeMap<String, PathBuf> {
        &self.stacks
    }

    /// Registers stack `name` at `path` (absolute).
    ///
    /// # Errors
    ///
    /// Returns an error when the name is invalid or taken, the path is not
    /// clean, absolute UTF-8, or the path or its directory name is already
    /// registered.
    pub fn add_stack(&mut self, name: &str, path: &Path) -> Result<()> {
        file::validate_stack(name, path)?;
        file::check_unique(&self.stacks, name, path)?;
        ensure!(
            !self.stacks.contains_key(name),
            "a stack named `{name}` is already registered"
        );
        self.stacks.insert(name.to_owned(), path.to_path_buf());
        Ok(())
    }

    /// Unregisters stack `name`. Returns whether it was registered.
    pub fn remove_stack(&mut self, name: &str) -> bool {
        self.stacks.remove(name).is_some()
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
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
                ("HOLO_TUNNEL_NETWORK".to_owned(), "holo_tunnel".to_owned()),
                (
                    "HOLO_DOCKFLARE_PUBLIC_GROUP".to_owned(),
                    "public-default-bypass".to_owned()
                ),
                (
                    "HOLO_DOCKFLARE_PRIVATE_GROUP".to_owned(),
                    "authenticated-default".to_owned()
                ),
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
    fn stacks_are_added_saved_and_removed() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("c.toml");
        let mut config = Config::load_from(path.clone(), no_env).unwrap();

        config.add_stack("edge", Path::new("/srv/edge")).unwrap();
        assert!(config.add_stack("edge", Path::new("/srv/other")).is_err());
        assert!(config.add_stack("rel", Path::new("relative")).is_err());
        assert!(config.add_stack("same", Path::new("/srv/edge")).is_err());
        assert!(config.add_stack("clash", Path::new("/other/edge")).is_err());
        config.save().unwrap();

        let mut reloaded = Config::load_from(path, no_env).unwrap();
        assert_eq!(reloaded.stacks()["edge"], PathBuf::from("/srv/edge"));
        assert!(reloaded.remove_stack("edge"));
        assert!(!reloaded.remove_stack("edge"));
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
}

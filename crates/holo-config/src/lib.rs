//! Host preferences for holo.
//!
//! Preferences live in a TOML file (see [`Config::load`]) and are exported to
//! `docker` and to plugins as `HOLO_*` variables, so Compose files and stack
//! `.env` files can use them, for example `PUBLIC_DOMAIN=${HOLO_PUBLIC_DOMAIN}`.
//! A `HOLO_*` variable already set in the environment overrides the file. The
//! file also records registered Docker stacks.
//!
//! Variables stored with `holo env` live in `env.toml` next to the config file
//! and are exported under their own names. Their values are secrets: only
//! [`mask`]ed forms appear in logs.

mod cli;
mod env;
mod env_cli;
mod file;
mod key;
mod lock;
mod save;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use tracing::debug;

pub use crate::cli::{
    ConfigArgs, STACK_DISABLED_MARKER, is_stack_enabled, run, write_preferences, write_stacks,
    write_stacks_json,
};
pub use crate::env::{FILE_NAME as ENV_FILE_NAME, mask, mask_in_text, shown};
pub use crate::env_cli::{EnvArgs, run_env};
use crate::file::default_path;
pub use crate::file::{dangling_link_error, read_or_empty};
pub use crate::key::Key;
pub use crate::lock::{BackupLock, BackupLockHeld, lock_paths};

/// Whether `holo env set` accepts `name`: the name rule and no reserved
/// name.
#[must_use]
pub fn is_variable_name(name: &str) -> bool {
    env::check_name(name).is_ok()
}

/// Whether a name can identify a stack in the registry.
#[must_use]
pub fn is_stack_name(name: &str) -> bool {
    key::is_simple_name(name)
}

/// Checks a GitHub repository as `owner/name`.
///
/// # Errors
///
/// Returns an error if the repository name has another form.
pub fn check_repository(repo: &str) -> Result<()> {
    ensure!(
        is_repository_name(repo),
        "repository `{repo}` must be `owner/name`"
    );
    Ok(())
}

fn is_repository_name(repo: &str) -> bool {
    let part = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    repo.split_once('/')
        .is_some_and(|(owner, name)| part(owner) && part(name))
}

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
    /// The default of `stacks_dir`, from `HOME`.
    stacks_default: Option<String>,
    /// The default of `backup_dir`, from `HOME`.
    backup_default: Option<String>,
    variables: env::Store,
    /// Stored variables that a non-empty environment variable overrides.
    variable_overrides: env::VariableValues,
}

impl Config {
    /// Loads the default config file, with overrides from the process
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
    /// unknown keys or invalid values, or when an override is invalid. Also
    /// returns an error when `env.toml` next to it is invalid.
    pub fn load_from(path: PathBuf, env: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let restic_pass = env("RESTIC_PASSWORD").filter(|value| !value.is_empty());
        let env_path = env::path_for(&path).map_err(|err| {
            scrub_unloaded_error(&err, &path, env::FILE_NAME, restic_pass.as_deref())
        })?;
        let variables = env::Store::read_quiet(env_path.clone()).map_err(|err| {
            scrub_unloaded_error(&err, &env_path, env::FILE_NAME, restic_pass.as_deref())
        })?;
        let variable_overrides: env::VariableValues = variables
            .iter()
            .filter_map(|(name, _)| {
                let value = env(name).filter(|value| !value.is_empty())?;
                debug!("{name} in the environment overrides the stored variable");
                Some((name.to_owned(), value))
            })
            .collect();
        let secrets = collect_load_secrets(&variables, &variable_overrides, restic_pass.as_deref());
        let file::Contents { values, stacks } = file::read(&path)
            .map_err(|err| anyhow::anyhow!("{}", mask_in_text(&format!("{err:#}"), &secrets)))?;
        let pref_count = values.len();
        let mut overrides = BTreeMap::new();
        for key in Key::ALL {
            let var = key.env_var();
            if let Some(value) = env(&var).filter(|value| !value.is_empty()) {
                key.validate(&value)
                    .with_context(|| format!("invalid {var}"))
                    .map_err(|err| {
                        anyhow::anyhow!("{}", mask_in_text(&format!("{err:#}"), &secrets))
                    })?;
                debug!("{var} overrides {}", key.name());
                overrides.insert(key, value);
            }
        }
        let home = env("HOME");
        let stacks_default = home_default(home.as_deref(), Key::StacksDir, "holo");
        let backup_default = home_default(home.as_deref(), Key::BackupDir, "holo-backups");
        env::warn_if_readable(variables.path(), &secrets);
        debug!(
            "loaded {} variable(s) from {}",
            variables.len(),
            mask_in_text(&variables.path().display().to_string(), &secrets)
        );
        debug!(
            "loaded {pref_count} preference(s) from {}",
            mask_in_text(&path.display().to_string(), &secrets)
        );
        Ok(Self {
            path,
            values,
            overrides,
            stacks,
            stacks_default,
            backup_default,
            variables,
            variable_overrides,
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
        let default = match key {
            Key::StacksDir => self.stacks_default.as_deref(),
            Key::BackupDir => self.backup_default.as_deref(),
            _ => key.default_value(),
        };
        default.map(|value| (value, Source::Default))
    }

    /// Sets `key` in the file after validating `value`, and saves the file
    /// under the lock.
    ///
    /// # Errors
    ///
    /// Returns an error when the value is invalid for the key, or the file
    /// cannot be locked, read or saved.
    pub fn set(&mut self, key: Key, value: &str) -> Result<()> {
        key.validate(value)?;
        self.change_file(|file| {
            let old = file.values.insert(key, value.to_owned());
            Ok(old.as_deref() != Some(value))
        })?;
        Ok(())
    }

    /// Removes `key` from the file, under the lock. Returns whether it was
    /// set there; when it was not, holo writes nothing.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be locked, read or saved.
    pub fn unset(&mut self, key: Key) -> Result<bool> {
        self.change_file(|file| Ok(file.values.remove(&key).is_some()))
    }

    /// Applies `change` to the config file as it is now: under the lock, it
    /// reads the file again, applies `change`, and saves the file when
    /// `change` says that it changed something. Keeps the file's new values
    /// and stacks either way.
    fn change_file(
        &mut self,
        change: impl FnOnce(&mut file::Contents) -> Result<bool>,
    ) -> Result<bool> {
        let _lock = lock::Lock::take(&self.path, &self.path)?;
        let mut contents = file::read(&self.path)?;
        let changed = change(&mut contents)?;
        if changed && let Err(err) = file::write(&self.path, &contents) {
            if err.is::<holo_sys::fs::ParentSyncError>() {
                self.values = contents.values;
                self.stacks = contents.stacks;
                return Err(err.context(format!(
                    "{} is in place, but its directory could not be synced",
                    self.path.display()
                )));
            }
            return Err(err);
        }
        self.values = contents.values;
        self.stacks = contents.stacks;
        Ok(changed)
    }

    /// Registered Docker stacks by name.
    #[must_use]
    pub fn stacks(&self) -> &BTreeMap<String, PathBuf> {
        &self.stacks
    }

    /// Checks whether the loaded registry already uses `name`.
    ///
    /// # Errors
    ///
    /// Returns an error if a stack named `name` is already registered.
    pub fn check_stack_name_free(&self, name: &str) -> Result<()> {
        file::check_stack_name_free(&self.stacks, name)
    }

    /// Registers stack `name` at `path` (absolute), and saves the file under
    /// the lock. The name and path are checked against the file as it is
    /// under the lock.
    ///
    /// # Errors
    ///
    /// Returns an error when the name is invalid or taken, the path is not
    /// clean, absolute UTF-8 with a directory name, the path or its directory
    /// name is already registered, or the file cannot be locked, read or saved.
    pub fn add_stack(&mut self, name: &str, path: &Path) -> Result<()> {
        self.add_stack_checked(name, path, |_| Ok(()))
    }

    /// Registers stack `name` at `path` after running `check` against the
    /// current stack map inside the configuration file lock.
    ///
    /// # Errors
    ///
    /// Returns an error when validation, uniqueness, or `check` fails, or when
    /// the file cannot be locked, read, or saved.
    pub fn add_stack_checked(
        &mut self,
        name: &str,
        path: &Path,
        check: impl FnOnce(&BTreeMap<String, PathBuf>) -> Result<()>,
    ) -> Result<()> {
        file::validate_stack(name, path)?;
        self.change_file(|file| {
            file::check_stack_name_free(&file.stacks, name)?;
            file::check_unique(&file.stacks, name, path)?;
            check(&file.stacks)?;
            file.stacks.insert(name.to_owned(), path.to_path_buf());
            Ok(true)
        })?;
        Ok(())
    }

    /// Unregisters stack `name`, under the lock. Returns whether it was
    /// registered; when it was not, holo writes nothing.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be locked, read or saved.
    pub fn remove_stack(&mut self, name: &str) -> Result<bool> {
        self.change_file(|file| Ok(file.stacks.remove(name).is_some()))
    }

    /// Host directory for persistent app data.
    #[must_use]
    pub fn data_dir(&self) -> PathBuf {
        PathBuf::from(self.get(Key::DataDir).unwrap_or_default())
    }

    /// Directory in which `holo stack new` creates stacks, if it has a
    /// value.
    #[must_use]
    pub fn stacks_dir(&self) -> Option<PathBuf> {
        self.get(Key::StacksDir).map(PathBuf::from)
    }

    /// Directory that holds backup runs, if it has a value.
    #[must_use]
    pub fn backup_dir(&self) -> Option<PathBuf> {
        self.get(Key::BackupDir).map(PathBuf::from)
    }

    /// Minimum free space to leave after a backup, in bytes.
    #[must_use]
    pub fn backup_min_free(&self) -> u64 {
        self.get(Key::BackupMinFree)
            .and_then(key::parse_size)
            .unwrap_or_default()
    }

    /// Docker network that stack containers join.
    #[must_use]
    pub fn docker_network(&self) -> &str {
        self.get(Key::DockerNetwork).unwrap_or_default()
    }

    /// GitHub repositories for community templates, in lookup order.
    pub fn template_repos(&self) -> impl Iterator<Item = &str> {
        self.get(Key::TemplateRepos)
            .unwrap_or(key::DEFAULT_TEMPLATE_REPOS)
            .split(',')
    }

    /// Host preference `HOLO_*` variables for subprocesses that do not
    /// interpolate Compose files or run plugins.
    #[must_use]
    pub fn preference_exports(&self) -> Vec<(String, String)> {
        Key::ALL
            .into_iter()
            .filter_map(|key| Some((key.env_var(), self.get(key)?.to_owned())))
            .collect()
    }

    /// Variables for child processes that interpolate Compose files or run
    /// plugins: every `HOLO_*` preference with a value, then each stored
    /// variable that the environment does not override (a child inherits
    /// holo's own value for those).
    #[must_use]
    pub fn exports(&self) -> Vec<(String, String)> {
        let mut exported = self.preference_exports();
        exported.extend(
            self.variables
                .iter()
                .filter(|(name, _)| self.variable_overrides.get(name).is_none())
                .map(|(name, value)| (name.to_owned(), value.to_owned())),
        );
        exported
    }

    /// File that `holo env` stores variables in.
    #[must_use]
    pub fn env_path(&self) -> &Path {
        self.variables.path()
    }

    /// The effective value of the stored variable `name` and where it comes
    /// from: [`Source::Env`] when the environment overrides it, else
    /// [`Source::File`].
    #[must_use]
    pub fn variable(&self, name: &str) -> Option<(&str, Source)> {
        let stored = self.variables.get(name)?;
        Some(match self.variable_overrides.get(name) {
            Some(value) => (value, Source::Env),
            None => (stored, Source::File),
        })
    }

    /// Names of the stored variables, sorted.
    pub fn variable_names(&self) -> impl Iterator<Item = &str> {
        self.variables.iter().map(|(name, _)| name)
    }

    /// Returns every stored `holo env` value and every active environment
    /// override so callers can redact both together.
    #[must_use]
    pub fn secret_values(&self) -> Vec<&str> {
        self.variables
            .iter()
            .map(|(_, value)| value)
            .chain(self.variable_overrides.values())
            .collect()
    }

    /// Replaces occurrences of stored `holo env` values (and their active
    /// environment overrides) in `text` with eight `*`, keeping surrounding
    /// text visible.
    #[must_use]
    pub fn mask_stored_values(&self, text: &str) -> String {
        let secrets = self.secret_values();
        mask_in_text(text, &secrets)
    }

    /// Stores `value` as `name` after checking both, and saves `env.toml`
    /// with mode 0600 under the lock.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid name, an empty value, or a value with
    /// a NUL character, or when the file cannot be locked, read or saved.
    /// The error never contains the value.
    pub fn set_variable(&mut self, name: &str, value: &str) -> Result<()> {
        self.set_variables(&[(name, value)])
    }

    /// Stores every name and value in `variables` as [`Config::set_variable`]
    /// does, in one write: either all of them are stored, or none.
    ///
    /// # Errors
    ///
    /// As [`Config::set_variable`], for the first name or value that is
    /// invalid.
    pub fn set_variables(&mut self, variables: &[(&str, &str)]) -> Result<()> {
        self.set_variables_with_env(variables, |name| std::env::var(name).ok())
    }

    fn set_variables_with_env(
        &mut self,
        variables: &[(&str, &str)],
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<()> {
        for (name, value) in variables {
            env::check_variable(name, value)?;
        }
        self.change_variables_with_env(
            |store| {
                let mut changed = false;
                for (name, value) in variables {
                    changed |= store.get(name) != Some(*value);
                    store.set(name, value)?;
                }
                Ok(changed)
            },
            env,
        )?;
        Ok(())
    }

    /// Removes the stored variable `name`, under the lock. Returns whether it
    /// was stored; when it was not, holo writes nothing.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be locked, read or saved.
    pub fn unset_variable(&mut self, name: &str) -> Result<bool> {
        self.change_variables_with_env(|store| Ok(store.unset(name)), |var| std::env::var(var).ok())
    }

    /// Applies `change` to `env.toml` as it is now, as
    /// [`Config::change_file`] does for the config file.
    fn change_variables_with_env(
        &mut self,
        change: impl FnOnce(&mut env::Store) -> Result<bool>,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<bool> {
        let _lock = lock::Lock::take(&self.path, self.variables.path())?;
        let mut store = env::Store::read(self.variables.path().to_path_buf())?;
        let changed = change(&mut store)?;
        if changed && let Err(err) = store.save() {
            if err.is::<holo_sys::fs::ParentSyncError>() {
                let path = store.path().to_path_buf();
                self.variable_overrides.sync(&store, env);
                self.variables = store;
                return Err(err.context(format!(
                    "{} is in place, but its directory could not be synced",
                    path.display()
                )));
            }
            return Err(err);
        }
        self.variable_overrides.sync(&store, env);
        self.variables = store;
        Ok(changed)
    }
}

fn collect_load_secrets<'a>(
    variables: &'a env::Store,
    variable_overrides: &'a env::VariableValues,
    restic_pass: Option<&'a str>,
) -> Vec<&'a str> {
    let mut secrets: Vec<&str> = variables
        .iter()
        .map(|(_, value)| value)
        .chain(variable_overrides.values())
        .filter(|value| !value.is_empty())
        .collect();
    if let Some(pw) = restic_pass {
        secrets.push(pw);
    }
    secrets
}

fn scrub_unloaded_error(
    err: &anyhow::Error,
    path: &Path,
    generic_name: &str,
    restic_pass: Option<&str>,
) -> anyhow::Error {
    let raw = format!("{err:#}");
    let full = path.display().to_string();
    let scrubbed = if full.is_empty() {
        raw
    } else {
        raw.replace(&full, generic_name)
    };
    let masked = match restic_pass {
        Some(pw) => mask_in_text(&scrubbed, &[pw]),
        None => scrubbed,
    };
    anyhow::anyhow!("{masked}")
}

/// A home-relative default, when HOME gives a valid absolute path.
fn home_default(home: Option<&str>, key: Key, folder: &str) -> Option<String> {
    let dir = Path::new(home.filter(|home| !home.is_empty())?).join(folder);
    let dir = dir.to_str()?;
    match key.validate(dir) {
        Ok(()) => Some(dir.to_owned()),
        Err(err) => {
            debug!("no default for {}: {err:#}", key.name());
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn checks_repositories() {
        for repo in ["example/holo-backup", "a.b/c_d", "l3uddz/holo"] {
            check_repository(repo).unwrap();
        }
        for repo in [
            "example", "a/b/c", "../x", "./x", "a b/c", "/x", "x/", "a/..",
        ] {
            assert!(check_repository(repo).is_err(), "{repo}");
        }
    }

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
    fn stacks_dir_defaults_to_holo_in_home() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("c.toml");
        let home =
            |value: &'static str| move |name: &str| (name == "HOME").then(|| value.to_owned());
        let config = Config::load_from(path.clone(), home("/home/alice")).unwrap();
        assert_eq!(config.get(Key::StacksDir), Some("/home/alice/holo"));
        assert_eq!(config.source(Key::StacksDir), Some(Source::Default));
        assert!(
            config
                .exports()
                .contains(&("HOLO_STACKS_DIR".to_owned(), "/home/alice/holo".to_owned()))
        );
        for bad in ["", "relative", "/home/a b", "/home/../x"] {
            let config = Config::load_from(path.clone(), home(bad)).unwrap();
            assert_eq!(config.stacks_dir(), None, "HOME={bad}");
        }
        assert_eq!(Config::load_from(path, no_env).unwrap().stacks_dir(), None);
    }

    #[test]
    fn backup_dir_defaults_to_holo_backups_in_home() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("c.toml");
        let config = Config::load_from(path.clone(), |name| {
            (name == "HOME").then(|| "/home/alice".to_owned())
        })
        .unwrap();
        assert_eq!(
            config.backup_dir(),
            Some(PathBuf::from("/home/alice/holo-backups"))
        );
        assert_eq!(config.source(Key::BackupDir), Some(Source::Default));
        assert!(config.exports().contains(&(
            "HOLO_BACKUP_DIR".to_owned(),
            "/home/alice/holo-backups".to_owned()
        )));
        assert_eq!(
            Config::load_from(path.clone(), no_env)
                .unwrap()
                .backup_dir(),
            None
        );
        assert_eq!(
            Config::load_from(path, |name| (name == "HOME").then(String::new))
                .unwrap()
                .backup_dir(),
            None
        );
    }

    #[test]
    fn stacks_dir_from_file_or_environment_wins_over_home() {
        let (_tmp, path) = config_file("stacks_dir = \"/srv/stacks\"\n");
        let env = |name: &str| match name {
            "HOME" => Some("/home/alice".to_owned()),
            _ => None,
        };
        let config = Config::load_from(path.clone(), env).unwrap();
        assert_eq!(config.stacks_dir(), Some(PathBuf::from("/srv/stacks")));
        assert_eq!(config.source(Key::StacksDir), Some(Source::File));
        let env = |name: &str| match name {
            "HOME" => Some("/home/alice".to_owned()),
            "HOLO_STACKS_DIR" => Some("/data/stacks".to_owned()),
            _ => None,
        };
        let config = Config::load_from(path, env).unwrap();
        assert_eq!(config.stacks_dir(), Some(PathBuf::from("/data/stacks")));
        assert_eq!(config.source(Key::StacksDir), Some(Source::Env));
    }

    #[test]
    fn set_save_and_reload() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("nested/config.toml");
        let mut config = Config::load_from(path.clone(), no_env).unwrap();
        config.set(Key::PublicDomain, "example.com").unwrap();
        config.set(Key::DataDir, "/srv").unwrap();
        assert!(config.set(Key::PublicIp, "nope").is_err());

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
    fn template_repos_use_the_effective_list_in_order() {
        let (_tmp, path) = config_file("");
        let default = Config::load_from(path, no_env).unwrap();
        assert_eq!(
            default.template_repos().collect::<Vec<_>>(),
            ["l3uddz/holo-templates"]
        );

        let (_tmp, path) = config_file("template_repos = \"first/templates,Second/Templates\"\n");
        let from_file = Config::load_from(path.clone(), no_env).unwrap();
        assert_eq!(
            from_file.template_repos().collect::<Vec<_>>(),
            ["first/templates", "Second/Templates"]
        );

        let overridden = Config::load_from(path, |name| {
            (name == "HOLO_TEMPLATE_REPOS").then(|| "example/other".to_owned())
        })
        .unwrap();
        assert_eq!(
            overridden.template_repos().collect::<Vec<_>>(),
            ["example/other"]
        );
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
                ("HOLO_BACKUP_KEEP_LOCAL".to_owned(), "1".to_owned()),
                ("HOLO_BACKUP_KEEP_REMOTE".to_owned(), "14".to_owned()),
                ("HOLO_BACKUP_VERIFY_DAYS".to_owned(), "7".to_owned()),
                ("HOLO_BACKUP_VERIFY_DATA".to_owned(), "rotate/20".to_owned()),
                ("HOLO_DOCKER_NETWORK".to_owned(), "holo".to_owned()),
                ("HOLO_PUBLIC_DOMAIN".to_owned(), "env.example".to_owned()),
                ("HOLO_UID".to_owned(), "1000".to_owned()),
                ("HOLO_TUNNEL_NETWORK".to_owned(), "holo_tunnel".to_owned()),
                ("HOLO_DIRECT_NETWORK".to_owned(), "holo_direct".to_owned()),
                (
                    "HOLO_DOCKFLARE_PUBLIC_GROUP".to_owned(),
                    "public-default-bypass".to_owned()
                ),
                (
                    "HOLO_DOCKFLARE_PRIVATE_GROUP".to_owned(),
                    "authenticated-default".to_owned()
                ),
                (
                    "HOLO_TEMPLATE_REPOS".to_owned(),
                    "l3uddz/holo-templates".to_owned()
                ),
            ]
        );
    }

    proptest::proptest! {
        #[test]
        fn proptest_exports_only_stored_variables_without_host_overrides(
            stored in proptest::collection::btree_map("APP_[A-Z]{1,8}", "[a-z]{1,12}", 1..6),
            overridden in proptest::collection::btree_map("HOST_[A-Z]{1,8}", "[a-z]{1,12}", 1..6),
        ) {
            let (_tmp, path) = config_file("");
            let mut variables = stored.clone();
            variables.extend(overridden.clone());
            fs::write(path.with_file_name("env.toml"), toml::to_string(&variables).unwrap())
                .unwrap();
            let config = Config::load_from(path, |name| {
                overridden.contains_key(name).then(|| "from-host".into())
            })
            .unwrap();

            assert_eq!(
                config.variable_names().collect::<Vec<_>>(),
                variables.keys().collect::<Vec<_>>()
            );
            for name in overridden.keys() {
                assert_eq!(config.variable(name), Some(("from-host", Source::Env)));
            }
            let exported: Vec<_> = config
                .exports()
                .into_iter()
                .filter(|(name, _)| !name.starts_with("HOLO_"))
                .collect();
            assert_eq!(exported, stored.into_iter().collect::<Vec<_>>());
        }
    }

    #[test]
    fn exports_stored_variables_after_preferences() {
        let (_tmp, path) = config_file("");
        let env_file = path.with_file_name("env.toml");
        fs::write(&env_file, "TUNNEL_ID = \"id\"\nTUNNEL_TOKEN = \"stored\"\n").unwrap();
        let env = |name: &str| (name == "TUNNEL_TOKEN").then(|| "from-env".to_owned());
        let config = Config::load_from(path, env).unwrap();

        let exports = config.exports();
        let names: Vec<_> = exports.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names.first(), Some(&"HOLO_DATA_DIR"));
        assert_eq!(names.last(), Some(&"TUNNEL_ID"));
        assert!(!names.contains(&"TUNNEL_TOKEN"), "{names:?}");
        assert_eq!(config.variable("TUNNEL_ID"), Some(("id", Source::File)));
        assert_eq!(
            config.variable("TUNNEL_TOKEN"),
            Some(("from-env", Source::Env))
        );
        assert_eq!(config.variable("MISSING"), None);
        assert_eq!(config.env_path(), env_file);
    }

    #[test]
    fn several_variables_are_stored_together_or_not_at_all() {
        let (_tmp, path) = config_file("");
        let env_file = path.with_file_name("env.toml");
        let mut config = Config::load_from(path, |_| None).unwrap();
        let error = config
            .set_variables(&[("MEDIA_DIR", "/srv/media"), ("APP_CLAIM", "bad\0value")])
            .unwrap_err();
        assert!(error.to_string().contains("APP_CLAIM"), "{error}");
        assert!(!format!("{error:#}").contains("bad"));
        assert!(!env_file.exists());
        assert_eq!(config.variable("MEDIA_DIR"), None);

        config
            .set_variables(&[("MEDIA_DIR", "/srv/media"), ("APP_CLAIM", "claim")])
            .unwrap();
        assert_eq!(
            fs::read_to_string(env_file).unwrap(),
            "APP_CLAIM = \"claim\"\nMEDIA_DIR = \"/srv/media\"\n"
        );
        assert_eq!(config.variable("APP_CLAIM"), Some(("claim", Source::File)));
    }

    #[test]
    fn debug_masks_stored_variables_and_environment_overrides() {
        let (_tmp, path) = config_file("");
        fs::write(
            path.with_file_name("env.toml"),
            "TUNNEL_TOKEN = \"stored-example\"\n",
        )
        .unwrap();
        let config = Config::load_from(path, |name| {
            (name == "TUNNEL_TOKEN").then(|| "override-from-shell".to_owned())
        })
        .unwrap();

        let debug = format!("{config:?}");
        assert!(!debug.contains("stored-example"), "{debug}");
        assert!(!debug.contains("override-from-shell"), "{debug}");
        assert!(debug.contains("s********e"), "{debug}");
        assert!(debug.contains("o********l"), "{debug}");
    }

    #[test]
    fn config_named_env_toml_is_rejected_without_showing_contents() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("env.toml");

        for contents in [
            "TUNNEL_TOKEN = \"example-secret\n",
            "TUNNEL_TOKEN = \"example-secret\"\n",
        ] {
            fs::write(&path, contents).unwrap();

            let err = Config::load_from(path.clone(), no_env).unwrap_err();
            let message = format!("{err:#}");
            assert!(message.contains("cannot be named env.toml"), "{message}");
            assert!(!message.contains("example-secret"), "{message}");
            assert!(!message.contains("TUNNEL_TOKEN"), "{message}");
        }
    }

    #[test]
    fn invalid_env_file_stops_loading() {
        let (_tmp, path) = config_file("");
        fs::write(path.with_file_name("env.toml"), "A = 1\n").unwrap();
        let err = Config::load_from(path, no_env).unwrap_err();
        assert!(format!("{err:#}").contains("env.toml"), "{err:#}");
    }

    #[test]
    fn config_load_errors_mask_secret_bearing_directories() {
        let secret = "cfg-err-secret-555";
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join(format!("dir-{secret}"));
        fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.toml");
        let env_file = dir.join("env.toml");

        // Valid env.toml + invalid config.toml: error masks the stored secret in the path.
        fs::write(&env_file, format!("TOKEN = \"{secret}\"\n")).unwrap();
        fs::write(&cfg, "unknown_key = \"x\"\n").unwrap();
        let err = format!("{:#}", Config::load_from(cfg.clone(), no_env).unwrap_err());
        assert!(err.contains("unknown key `unknown_key`"), "{err}");
        assert!(err.contains("dir-********"), "{err}");
        assert!(!err.contains(secret), "{err}");

        // Invalid env.toml (secrets cannot be loaded): directory path is scrubbed to `env.toml`.
        fs::write(&env_file, "TOKEN = 123\n").unwrap();
        fs::write(&cfg, "").unwrap();
        let err = format!("{:#}", Config::load_from(cfg, no_env).unwrap_err());
        assert!(err.contains("env.toml"), "{err}");
        assert!(!err.contains(secret), "{err}");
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
    fn config_refuses_the_filesystem_root_as_a_stack_path() {
        let (_tmp, path) = config_file("[stacks]\nmedia = \"/\"\n");
        let err = Config::load_from(path, no_env).unwrap_err();
        assert!(
            format!("{err:#}").contains("stack `media` path cannot be the filesystem root (`/`)"),
            "{err:#}"
        );
    }

    #[test]
    fn add_stack_reports_a_taken_name_before_a_project_clash() {
        let (_tmp, path) = config_file("[stacks]\nmedia = \"/srv/a/media\"\n");
        let mut config = Config::load_from(path, no_env).unwrap();
        let err = config
            .add_stack("media", Path::new("/srv/b/media"))
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "a stack named `media` is already registered"
        );
        assert_eq!(config.stacks()["media"], Path::new("/srv/a/media"));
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

        let mut reloaded = Config::load_from(path, no_env).unwrap();
        assert_eq!(reloaded.stacks()["edge"], PathBuf::from("/srv/edge"));
        assert!(reloaded.remove_stack("edge").unwrap());
        assert!(!reloaded.remove_stack("edge").unwrap());
    }

    #[test]
    fn check_stack_name_free_distinguishes_free_and_taken_names() {
        let tmp = TempDir::new().unwrap();
        let mut config = Config::load_from(tmp.path().join("c.toml"), no_env).unwrap();
        config.add_stack("edge", Path::new("/srv/edge")).unwrap();
        assert!(config.check_stack_name_free("edge").is_err());
        assert!(config.check_stack_name_free("fresh").is_ok());
    }

    #[test]
    fn save_does_not_persist_overrides_or_leave_temp_files() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("c.toml");
        let env = |name: &str| (name == "HOLO_HOSTNAME").then(|| "env-host".to_owned());
        let mut config = Config::load_from(path.clone(), env).unwrap();
        config.set(Key::Uid, "1000").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "uid = \"1000\"\n");
        assert_eq!(names(tmp.path()), [".c.toml.lock", "c.toml"]);
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn keeps_changes_saved_after_it_loaded() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("c.toml");
        let mut first = Config::load_from(path.clone(), no_env).unwrap();
        let mut second = Config::load_from(path.clone(), no_env).unwrap();
        second.set(Key::Timezone, "Europe/London").unwrap();
        second.set_variable("B", "2").unwrap();
        first.set(Key::Hostname, "server-1").unwrap();
        first.set_variable("A", "1").unwrap();
        first.add_stack("edge", Path::new("/srv/edge")).unwrap();

        let reloaded = Config::load_from(path, no_env).unwrap();
        assert_eq!(reloaded.get(Key::Timezone), Some("Europe/London"));
        assert_eq!(reloaded.get(Key::Hostname), Some("server-1"));
        assert_eq!(reloaded.variable_names().collect::<Vec<_>>(), ["A", "B"]);
        // The first copy now holds what it read under the lock.
        assert_eq!(first.get(Key::Timezone), Some("Europe/London"));
        assert_eq!(first.variable("B").map(|(value, _)| value), Some("2"));
    }

    #[test]
    fn invalid_input_takes_no_lock() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("holo/c.toml");
        let mut config = Config::load_from(path, no_env).unwrap();
        assert!(config.set(Key::PublicIp, "nope").is_err());
        assert!(config.set_variable("A", "").is_err());
        assert!(config.set_variable("bad", "1").is_err());
        assert!(config.add_stack("rel", Path::new("relative")).is_err());
        assert!(!tmp.path().join("holo").exists());
    }

    #[test]
    fn nothing_to_change_writes_no_file() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("c.toml");
        let mut config = Config::load_from(path.clone(), no_env).unwrap();
        assert!(!config.unset(Key::Hostname).unwrap());
        assert!(!config.unset_variable("A").unwrap());
        assert!(!config.remove_stack("edge").unwrap());
        assert_eq!(names(tmp.path()), [".c.toml.lock"]);

        // Setting a value that is already stored writes nothing either.
        fs::write(&path, "uid = 1000\n").unwrap();
        let mut config = Config::load_from(path.clone(), no_env).unwrap();
        config.set(Key::Uid, "1000").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "uid = 1000\n");
    }

    #[test]
    fn preference_exports_omit_stored_env_secrets() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("c.toml");
        let mut config = Config::load_from(path, no_env).unwrap();
        config.set(Key::Hostname, "server-1").unwrap();
        config.set_variable("APP_SECRET", "s3cret").unwrap();

        let prefs = config.preference_exports();
        assert!(prefs.contains(&("HOLO_HOSTNAME".to_owned(), "server-1".to_owned())));
        assert!(prefs.iter().all(|(name, _)| name != "APP_SECRET"));
        assert!(
            config
                .exports()
                .contains(&("APP_SECRET".to_owned(), "s3cret".to_owned()))
        );
    }

    #[test]
    fn environment_override_persists_after_storing_variable() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("c.toml");
        let env = |name: &str| (name == "APP_TOKEN").then(|| "from-env".to_owned());
        let mut config = Config::load_from(path, env).unwrap();

        config
            .set_variables_with_env(&[("APP_TOKEN", "from-file"), ("PLAIN", "stored")], env)
            .unwrap();

        assert_eq!(
            config.variable("APP_TOKEN"),
            Some(("from-env", Source::Env))
        );
        assert_eq!(config.variable("PLAIN"), Some(("stored", Source::File)));
        let exported = config.exports();
        assert!(exported.iter().all(|(name, _)| name != "APP_TOKEN"));
        assert!(exported.contains(&("PLAIN".to_owned(), "stored".to_owned())));
        assert_eq!(config.mask_stored_values("v=from-env"), "v=********");

        assert!(config.unset_variable("APP_TOKEN").unwrap());
        assert_eq!(config.variable("APP_TOKEN"), None);
        assert_eq!(config.mask_stored_values("v=from-env"), "v=from-env");
    }

    #[test]
    fn add_stack_checked_runs_predicate_against_latest_locked_file() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("config.toml");
        let mut first = Config::load_from(file.clone(), |_| None).unwrap();
        let mut second = Config::load_from(file.clone(), |_| None).unwrap();

        first.add_stack("outer", Path::new("/srv/outer")).unwrap();
        let err = second
            .add_stack_checked("inner", Path::new("/srv/outer/inner"), |stacks| {
                anyhow::ensure!(
                    !stacks.contains_key("outer"),
                    "outer was registered concurrently"
                );
                Ok(())
            })
            .unwrap_err();
        assert!(err.to_string().contains("concurrently"), "{err}");
        let reloaded = Config::load_from(file, |_| None).unwrap();
        assert!(!reloaded.stacks().contains_key("inner"));
    }

    #[test]
    fn load_from_scrubs_restic_password_from_config_load_error() {
        let tmp = TempDir::new().unwrap();
        let secret = "restic-load-secret-value";
        let dir = tmp.path().join(secret);
        fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.toml");
        fs::write(&cfg, "not valid toml = [\n").unwrap();

        let err = Config::load_from(cfg, |name| {
            (name == "RESTIC_PASSWORD").then(|| secret.to_owned())
        })
        .unwrap_err();
        let text = format!("{err:#}");
        assert!(!text.contains(secret), "{text}");
        assert!(text.contains("********"), "{text}");
    }

    #[test]
    fn backup_min_free_parses_default_and_configured_sizes() {
        let tmp = TempDir::new().unwrap();
        let mut config = Config::load_from(tmp.path().join("c.toml"), no_env).unwrap();
        assert_eq!(config.backup_min_free(), 0);

        config.set(Key::BackupMinFree, "512M").unwrap();
        assert_eq!(config.backup_min_free(), 512 * 1024 * 1024);
    }
}

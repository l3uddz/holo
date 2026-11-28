//! Stack layout: discovery of the stack root and its services.
//!
//! A stack root contains a base `compose.yml` and service directories under
//! the groups `core/` and `app/`, each with its own `compose.yml`. A regular
//! `.disabled` file in a service directory excludes that service.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};

/// Service groups in deployment order.
const GROUPS: [&str; 2] = ["core", "app"];
/// Base and per-service Compose file name.
pub(crate) const COMPOSE_FILE: &str = "compose.yml";
const DISABLED_MARKER: &str = ".disabled";

/// A located stack root.
pub(crate) struct Stack {
    root: PathBuf,
}

impl Stack {
    /// Uses `dir` when given. Otherwise searches upwards from `cwd` for a
    /// `compose.yml` beside `core/` or `app/`, falling back to `cwd` itself
    /// when it has a `compose.yml` (a stack with no services yet).
    pub(crate) fn locate(dir: Option<&Path>, cwd: &Path) -> Result<Self> {
        if let Some(dir) = dir {
            if !dir.join(COMPOSE_FILE).is_file() {
                bail!("{} has no {COMPOSE_FILE}", dir.display());
            }
            return Ok(Self { root: dir.into() });
        }
        cwd.ancestors()
            .find(|candidate| Self::is_root(candidate))
            .or_else(|| cwd.join(COMPOSE_FILE).is_file().then_some(cwd))
            .map(|root| Self { root: root.into() })
            .with_context(|| {
                format!(
                    "no stack found in {} or its parents (expected {COMPOSE_FILE} beside core/ or app/); use --dir",
                    cwd.display()
                )
            })
    }

    /// A service directory also has a `compose.yml`, so require a group directory.
    fn is_root(dir: &Path) -> bool {
        dir.join(COMPOSE_FILE).is_file() && GROUPS.iter().any(|group| dir.join(group).is_dir())
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// All services: `core` before `app`, each sorted by byte order of their
    /// Compose path (matching `LC_ALL=C sort`).
    pub(crate) fn services(&self) -> Result<Vec<Service>> {
        let mut services = Vec::new();
        for group in GROUPS {
            let mut found = self.group_services(group)?;
            found.sort_by_cached_key(Service::compose_path);
            services.extend(found);
        }
        Ok(services)
    }

    fn group_services(&self, group: &'static str) -> Result<Vec<Service>> {
        let group_dir = self.root.join(group);
        let entries = match fs::read_dir(&group_dir) {
            Ok(entries) => entries,
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return Ok(Vec::new());
            }
            Err(err) => {
                return Err(err).with_context(|| format!("failed to read {}", group_dir.display()));
            }
        };

        let mut services = Vec::new();
        for entry in entries {
            let entry = entry.with_context(|| format!("failed to read {}", group_dir.display()))?;
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                bail!(
                    "service directory name is not UTF-8: {}",
                    entry.path().display()
                );
            };
            // Shell globs skip hidden entries; so do we.
            if name.starts_with('.') || !entry.path().join(COMPOSE_FILE).exists() {
                continue;
            }
            services.push(Service {
                group,
                name: name.to_owned(),
                dir: entry.path(),
            });
        }
        Ok(services)
    }

    /// Finds a service by `name` or `group/name`.
    pub(crate) fn find(&self, query: &str) -> Result<Service> {
        let mut matches: Vec<Service> = self
            .services()?
            .into_iter()
            .filter(|service| service.id() == query || service.name == query)
            .collect();
        match matches.len() {
            0 => bail!("no service named `{query}`; see `holo docker ls`"),
            1 => Ok(matches.remove(0)),
            _ => {
                let ids: Vec<String> = matches.iter().map(Service::id).collect();
                bail!("`{query}` is ambiguous: use one of {}", ids.join(", "))
            }
        }
    }
}

/// A service directory with a `compose.yml`.
pub(crate) struct Service {
    group: &'static str,
    name: String,
    dir: PathBuf,
}

impl Service {
    /// `group/name`.
    pub(crate) fn id(&self) -> String {
        format!("{}/{}", self.group, self.name)
    }

    /// Compose file path relative to the stack root.
    pub(crate) fn compose_path(&self) -> String {
        format!("{}/{COMPOSE_FILE}", self.id())
    }

    pub(crate) fn is_enabled(&self) -> bool {
        !self.marker().is_file()
    }

    /// Creates or removes the `.disabled` marker. Returns whether anything changed.
    pub(crate) fn set_enabled(&self, enabled: bool) -> Result<bool> {
        if self.is_enabled() == enabled {
            return Ok(false);
        }
        let marker = self.marker();
        let result = if enabled {
            fs::remove_file(&marker)
        } else {
            fs::write(&marker, "")
        };
        result.with_context(|| format!("failed to update {}", marker.display()))?;
        Ok(true)
    }

    fn marker(&self) -> PathBuf {
        self.dir.join(DISABLED_MARKER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn stack(services: &[&str]) -> TempDir {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join(COMPOSE_FILE), "services: {}\n").unwrap();
        for service in services {
            let dir = tmp.path().join(service);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(COMPOSE_FILE), "services: {}\n").unwrap();
        }
        tmp
    }

    fn ids(stack: &Stack) -> Vec<String> {
        stack.services().unwrap().iter().map(Service::id).collect()
    }

    #[test]
    fn orders_core_before_app_and_sorts_by_path_bytes() {
        let tmp = stack(&["app/b", "app/a", "core/z", "core/a-b", "core/a"]);
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();
        // "a-b/" sorts before "a/" because '-' (0x2d) < '/' (0x2f).
        assert_eq!(
            ids(&stack),
            ["core/a-b", "core/a", "core/z", "app/a", "app/b"]
        );
    }

    #[test]
    fn skips_hidden_dirs_and_dirs_without_compose_file() {
        let tmp = stack(&["core/.hidden", "core/real"]);
        fs::create_dir_all(tmp.path().join("core/empty")).unwrap();
        fs::write(tmp.path().join("core/file"), "").unwrap();
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();
        assert_eq!(ids(&stack), ["core/real"]);
    }

    #[test]
    fn missing_groups_are_empty() {
        let tmp = stack(&["app/only"]);
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();
        assert_eq!(ids(&stack), ["app/only"]);
    }

    #[test]
    fn locate_searches_upwards_past_service_dirs() {
        let tmp = stack(&["core/svc"]);
        let cwd = tmp.path().join("core/svc");
        let stack = Stack::locate(None, &cwd).unwrap();
        assert_eq!(stack.root(), tmp.path());
    }

    #[test]
    fn locate_falls_back_to_a_cwd_without_service_groups() {
        let tmp = stack(&[]);
        let stack = Stack::locate(None, tmp.path()).unwrap();
        assert_eq!(stack.root(), tmp.path());
        assert!(stack.services().unwrap().is_empty());
    }

    #[test]
    fn locate_fails_outside_a_stack() {
        let tmp = TempDir::new().unwrap();
        assert!(Stack::locate(None, tmp.path()).is_err());
        assert!(Stack::locate(Some(tmp.path()), tmp.path()).is_err());
    }

    #[test]
    fn find_by_name_or_id_and_reports_ambiguity() {
        let tmp = stack(&["core/redis", "core/db", "app/db"]);
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();
        assert_eq!(stack.find("redis").unwrap().id(), "core/redis");
        assert_eq!(stack.find("app/db").unwrap().id(), "app/db");
        let err = stack.find("db").err().unwrap().to_string();
        assert!(err.contains("ambiguous"), "{err}");
        assert!(stack.find("nope").is_err());
    }

    #[test]
    fn set_enabled_toggles_marker() {
        let tmp = stack(&["app/plex"]);
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();
        let plex = stack.find("plex").unwrap();
        assert!(plex.is_enabled());
        assert!(plex.set_enabled(false).unwrap());
        assert!(!plex.is_enabled());
        assert!(!plex.set_enabled(false).unwrap());
        assert!(plex.set_enabled(true).unwrap());
        assert!(plex.is_enabled());
    }

    #[test]
    fn only_a_regular_file_disables() {
        let tmp = stack(&["app/plex"]);
        fs::create_dir(tmp.path().join("app/plex/.disabled")).unwrap();
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();
        assert!(stack.find("plex").unwrap().is_enabled());
    }
}

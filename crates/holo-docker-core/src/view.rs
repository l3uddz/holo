//! The backup planner's projection of registered stacks and resolved Compose services.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use holo_config::{Config, dangling_link_error};
use holo_sys::process::CancelHandle;
use serde_json::Value;

use crate::compose;
use crate::nocow::{self, Mount};
use crate::registry::{StackNesting, stack_nesting};
use crate::stack::Stack;

/// A registered stack and the outcome of resolving its Compose configuration.
pub struct StackView {
    /// Registered stack name.
    pub name: String,
    /// Service directories, including disabled ones.
    pub services: Vec<ServiceView>,
    /// The subset of Compose used by backup.
    pub compose: Result<Vec<ComposeService>>,
}

/// A service directory in a registered stack.
pub struct ServiceView {
    /// Name of the service directory.
    pub name: String,
    /// Directory that holds the service's Compose file.
    pub dir: PathBuf,
    /// Whether the service is included in generated Compose.
    pub enabled: bool,
}

/// A Compose service projected to backup labels, `holo.btrfs.nocow` label, and
/// mounts.
pub struct ComposeService {
    /// Compose service name.
    pub name: String,
    /// Labels whose names start with `holo.backup.`.
    pub backup_labels: BTreeMap<String, String>,
    /// Unescaped `holo.btrfs.nocow` label value, if present as a string.
    pub nocow_label: Option<String>,
    /// Host bind sources.
    pub binds: Vec<Bind>,
    /// Names of named volumes.
    pub volumes: Vec<String>,
    /// All container mounts (`volumes` and `tmpfs`) for resolving
    /// `holo.btrfs.nocow` paths during restore.
    pub mounts: Vec<Mount>,
}

/// A resolved bind source.
pub struct Bind {
    /// Path on the Docker host.
    pub source: PathBuf,
}

/// Reads a registered stack's service directories, including disabled ones.
///
/// # Errors
///
/// Returns an error if the stack or its services cannot be read.
pub fn backup_services(root: &Path) -> Result<Vec<ServiceView>> {
    let services = Stack::open(root)?.services_checked()?;
    Ok(services
        .iter()
        .map(|service| ServiceView {
            name: service.name().to_owned(),
            dir: service.dir().to_path_buf(),
            enabled: service.is_enabled(),
        })
        .collect())
}

/// The service names of a stack copy that a restore unpacked: those of
/// [`backup_services`], and entries whose link misses its target in the
/// copy, such as a `compose.yml` linked to a file outside the stack.
///
/// # Errors
///
/// Returns an error if the stack copy or its services cannot be read.
pub fn staged_services(root: &Path) -> Result<BTreeSet<String>> {
    let mut names: BTreeSet<String> = backup_services(root)?
        .into_iter()
        .map(|service| service.name)
        .collect();
    names.extend(Stack::open(root)?.linked_service_names()?);
    Ok(names)
}

/// Resolves each registered stack quietly, without changing its generated
/// files, keeping only backup labels and mounts. A Compose error belongs to
/// its stack.
///
/// # Errors
///
/// Returns an error if a registered folder is not a stack, its services cannot
/// be read, a visible entry or one of its Compose files links to a missing
/// target, or one registered stack is inside another.
pub fn backup_view(config: &Config) -> Result<Vec<StackView>> {
    backup_view_with(config, None)
}

/// Like [`backup_view`], stopping between stacks and terminating running
/// Compose lookups when `cancel` is triggered.
///
/// # Errors
///
/// Returns an error if cancelled or on the same validation errors as
/// [`backup_view`].
pub fn backup_view_cancellable(config: &Config, cancel: &CancelHandle) -> Result<Vec<StackView>> {
    backup_view_with(config, Some(cancel))
}

fn backup_view_with(config: &Config, cancel: Option<&CancelHandle>) -> Result<Vec<StackView>> {
    // Refuse nested stacks before resolving Compose for any stack.
    let stacks = config
        .stacks()
        .iter()
        .map(|(name, root)| {
            let stack = Stack::open_registered(name, root)?;
            check_backup_nesting(config, name, root)?;
            Ok((name, stack))
        })
        .collect::<Result<Vec<_>>>()?;
    stacks
        .into_iter()
        .map(|(name, stack)| {
            if cancel.is_some_and(CancelHandle::is_cancelled) {
                bail!("backup view lookup cancelled");
            }
            let services = backup_services(stack.root())?;
            // Restore also reads services from staged stacks, where external links can dangle.
            if let Some(link) = stack.dangling_link()? {
                return Err(dangling_link_error(&link, "check it"));
            }
            let resolved = match cancel {
                Some(cancel) => {
                    compose::resolved_for_backup_cancellable(name, &stack, config, true, cancel)
                }
                None => compose::resolved_for_backup(name, &stack, config, true),
            };
            let compose = resolved.and_then(|value| {
                compose::check_default_network(&value)?;
                Ok(project(&value))
            });
            Ok(StackView {
                name: name.clone(),
                services,
                compose,
            })
        })
        .collect()
}

fn check_backup_nesting(config: &Config, name: &str, root: &Path) -> Result<()> {
    let Some(nesting) = stack_nesting(root, config.stacks()).next() else {
        return Ok(());
    };
    let ((inner, inner_path), (outer, outer_path)) = match nesting {
        StackNesting::Inner {
            name: inner, path, ..
        } => ((inner, path), (name, root)),
        StackNesting::Outer { name: outer, path } => ((name, root), (outer, path)),
    };
    bail!(
        "stack `{inner}` ({}) is inside stack `{outer}` ({}); holo does not back up a stack inside another stack; move it out, or run holo stack rm {inner}",
        inner_path.display(),
        outer_path.display()
    )
}

fn project(value: &Value) -> Vec<ComposeService> {
    value["services"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, service)| {
            let backup_labels = service["labels"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(name, _)| name.starts_with("holo.backup."))
                .filter_map(|(name, value)| {
                    Some((name.clone(), compose::unescape(value.as_str()?)))
                })
                .collect();
            let nocow_label = nocow::extract_label(name, service, true).ok().flatten();
            let mounts = nocow::mounts_from_resolved(service);
            let volumes = service["volumes"].as_array().into_iter().flatten();
            let mut projected = ComposeService {
                name: name.clone(),
                backup_labels,
                nocow_label,
                binds: Vec::new(),
                volumes: Vec::new(),
                mounts,
            };
            for mount in volumes {
                let Some(source) = mount["source"].as_str() else {
                    continue;
                };
                match mount["type"].as_str() {
                    Some("bind") => projected.binds.push(Bind {
                        source: PathBuf::from(compose::unescape(source)),
                    }),
                    Some("volume") => projected.volumes.push(source.to_owned()),
                    _ => {}
                }
            }
            projected
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_registered_folder_needs_the_stack_marker() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let err = Stack::open_registered("media", root).err().unwrap();
        assert_eq!(
            err.to_string(),
            format!(
                "stack media at {} is not a stack: it has no service, no compose.yml and no .holo-stack; if it is on another filesystem, mount it, or run holo stack rm media",
                root.display()
            )
        );

        std::fs::write(root.join(".holo-stack"), "").unwrap();
        assert!(Stack::open_registered("media", root).is_ok());
    }

    #[test]
    fn backup_services_and_staged_services_report_enabled_disabled_and_dangling() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("web")).unwrap();
        std::fs::write(root.join("web/compose.yml"), "services: {}\n").unwrap();
        std::fs::create_dir_all(root.join("off")).unwrap();
        std::fs::write(root.join("off/compose.yml"), "services: {}\n").unwrap();
        std::fs::write(root.join("off/.disabled"), "").unwrap();

        let services = backup_services(root).unwrap();
        assert_eq!(services.len(), 2);
        assert_eq!(services[0].name, "off");
        assert!(!services[0].enabled);
        assert_eq!(services[1].name, "web");
        assert!(services[1].enabled);

        std::fs::create_dir_all(root.join("linked")).unwrap();
        std::os::unix::fs::symlink(root.join("missing.yml"), root.join("linked/compose.yml"))
            .unwrap();
        let staged = staged_services(root).unwrap();
        assert_eq!(
            staged,
            BTreeSet::from(["linked".to_owned(), "off".to_owned(), "web".to_owned()])
        );
    }

    #[test]
    fn check_backup_nesting_rejects_inner_and_outer_nested_stacks() {
        let dir = tempfile::tempdir().unwrap();
        let outer = dir.path().join("outer");
        let inner = outer.join("inner");
        let sibling = dir.path().join("sibling");
        for stack in [&outer, &inner, &sibling] {
            std::fs::create_dir_all(stack).unwrap();
            std::fs::write(stack.join(".holo-stack"), "").unwrap();
        }
        let mut config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        config.add_stack("outer", &outer).unwrap();
        config.add_stack("sibling", &sibling).unwrap();
        check_backup_nesting(&config, "outer", &outer).unwrap();

        config.add_stack("inner", &inner).unwrap();
        let err_outer = check_backup_nesting(&config, "outer", &outer).unwrap_err();
        assert!(
            err_outer.to_string().contains("is inside stack"),
            "{err_outer:#}"
        );
        let err_inner = check_backup_nesting(&config, "inner", &inner).unwrap_err();
        assert!(
            err_inner.to_string().contains("is inside stack"),
            "{err_inner:#}"
        );
    }

    #[test]
    fn project_extracts_backup_labels_nocow_binds_and_volumes() {
        let resolved = serde_json::json!({
            "services": {
                "plex": {
                    "labels": {
                        "holo.backup.exclude": "Cache/$$1",
                        "holo.btrfs.nocow": "/config/db",
                        "other": "ignored"
                    },
                    "volumes": [
                        {"type": "bind", "source": "/opt/plex/$$cfg", "target": "/config"},
                        {"type": "volume", "source": "plex_cache", "target": "/cache"},
                        {"type": "tmpfs", "target": "/tmp"}
                    ]
                }
            }
        });
        let services = project(&resolved);
        assert_eq!(services.len(), 1);
        let svc = &services[0];
        assert_eq!(svc.name, "plex");
        assert_eq!(
            svc.backup_labels
                .get("holo.backup.exclude")
                .map(String::as_str),
            Some("Cache/$1")
        );
        assert_eq!(svc.nocow_label.as_deref(), Some("/config/db"));
        assert_eq!(svc.binds.len(), 1);
        assert_eq!(svc.binds[0].source, PathBuf::from("/opt/plex/$cfg"));
        assert_eq!(svc.volumes, ["plex_cache"]);
    }

    #[test]
    fn backup_view_and_cancellable_resolve_compose_and_stop_on_cancel() {
        use holo_config::Key;
        use std::os::unix::fs::PermissionsExt as _;

        const CHILD_BIN_ENV: &str = "HOLO_TEST_VIEW_BACKUP_BIN";
        let Some(bin_dir) = std::env::var_os(CHILD_BIN_ENV) else {
            let dir = tempfile::tempdir().unwrap();
            let bin = dir.path().join("bin");
            std::fs::create_dir(&bin).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "view::tests::backup_view_and_cancellable_resolve_compose_and_stop_on_cancel",
                    "--test-threads=1",
                ])
                .env(CHILD_BIN_ENV, &bin)
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "child view probe failed ({:?}):\n{stdout}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };

        let docker = PathBuf::from(bin_dir).join("docker");
        std::fs::write(
            &docker,
            "#!/bin/sh\nprintf '{\"name\":\"apps\",\"services\":{\"web\":{\"volumes\":[{\"type\":\"bind\",\"source\":\"/opt/web\",\"target\":\"/data\"}]}}}\\n'\n",
        )
        .unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let stack = dir.path().join("apps");
        std::fs::create_dir_all(stack.join("web")).unwrap();
        std::fs::write(stack.join("web/compose.yml"), "services: {}\n").unwrap();

        let mut config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        config.set(Key::DockerGid, "999").unwrap();
        config.add_stack("apps", &stack).unwrap();

        let assert_web_view = |views: &[StackView]| {
            assert_eq!(views.len(), 1);
            assert_eq!(views[0].name, "apps");
            let services = views[0].compose.as_ref().unwrap();
            assert_eq!(services.len(), 1);
            assert_eq!(services[0].name, "web");
            assert_eq!(services[0].binds[0].source, PathBuf::from("/opt/web"));
        };

        assert_web_view(&backup_view(&config).unwrap());

        let active = CancelHandle::new();
        assert_web_view(&backup_view_cancellable(&config, &active).unwrap());

        let cancelled = CancelHandle::new();
        cancelled.cancel();
        let err = backup_view_cancellable(&config, &cancelled).err().unwrap();
        assert!(err.to_string().contains("cancelled"), "{err:#}");
    }
}

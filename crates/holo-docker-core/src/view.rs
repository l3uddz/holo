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
}

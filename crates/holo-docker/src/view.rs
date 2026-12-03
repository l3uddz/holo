//! The backup planner's projection of registered stacks and resolved Compose services.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::{Config, dangling_link_error};
use serde_json::Value;

use crate::compose;
use crate::deploy::Deployment;
use crate::stack::Stack;
use crate::stacks::{StackNesting, stack_nesting};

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

/// A Compose service projected to backup labels and mounts.
pub struct ComposeService {
    /// Compose service name.
    pub name: String,
    /// Labels whose names start with `holo.backup.`.
    pub backup_labels: BTreeMap<String, String>,
    /// Host bind sources.
    pub binds: Vec<Bind>,
    /// Names of named volumes.
    pub volumes: Vec<String>,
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
    let services = Stack::open(root)?.services_strictly().with_context(|| {
        format!(
            "cannot check the services of stack folder {}; make every folder in it readable for holo, or move the folder out of the stack",
            root.display()
        )
    })?;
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
    names.extend(Stack::open(root)?.linked_services()?);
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
    // Refuse nested stacks before resolving Compose for any stack.
    let stacks = config
        .stacks()
        .iter()
        .map(|(name, root)| {
            let stack = open_registered_stack(name, root)?;
            check_backup_nesting(config, name, root)?;
            Ok((name, stack))
        })
        .collect::<Result<Vec<_>>>()?;
    stacks
        .into_iter()
        .map(|(name, stack)| {
            let services = backup_services(stack.root())?;
            // Restore also reads services from staged stacks, where external links can dangle.
            if let Some(link) = stack.dangling_link()? {
                return Err(dangling_link_error(&link, "check it"));
            }
            let compose = Deployment::new(name, &stack, config)
                .quiet()
                .resolved_for_backup()
                .and_then(|value| {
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

fn open_registered_stack(name: &str, root: &Path) -> Result<Stack> {
    let stack = Stack::open(root)?;
    ensure!(
        stack.is_stack(),
        "stack {name} at {} is not a stack: it has no service, no compose.yml and no .holo-stack; if it is on another filesystem, mount it, or run holo stack rm {name}",
        root.display()
    );
    Ok(stack)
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
                .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
                .collect();
            let volumes = service["volumes"].as_array().into_iter().flatten();
            let mut projected = ComposeService {
                name: name.clone(),
                backup_labels,
                binds: Vec::new(),
                volumes: Vec::new(),
            };
            for mount in volumes {
                let Some(source) = mount["source"].as_str() else {
                    continue;
                };
                match mount["type"].as_str() {
                    Some("bind") => projected.binds.push(Bind {
                        source: PathBuf::from(source),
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
        let err = open_registered_stack("media", root).err().unwrap();
        assert_eq!(
            err.to_string(),
            format!(
                "stack media at {} is not a stack: it has no service, no compose.yml and no .holo-stack; if it is on another filesystem, mount it, or run holo stack rm media",
                root.display()
            )
        );

        std::fs::write(root.join(".holo-stack"), "").unwrap();
        assert!(open_registered_stack("media", root).is_ok());
    }
}

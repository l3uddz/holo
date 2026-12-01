//! The backup planner's projection of registered stacks and resolved Compose services.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use holo_config::Config;
use serde_json::Value;

use crate::compose;
use crate::deploy::Deployment;
use crate::stack::Stack;

/// A registered stack and the outcome of resolving its Compose configuration.
pub struct StackView {
    /// Registered stack name.
    pub name: String,
    /// Registered stack directory.
    pub root: PathBuf,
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
    /// Whether the container mounts the source read-only.
    pub read_only: bool,
}

/// Reads a registered stack's service directories, including disabled ones.
///
/// # Errors
///
/// Returns an error if the stack or its services cannot be read.
pub fn backup_services(root: &Path) -> Result<Vec<ServiceView>> {
    Stack::open(root)?.services().map(|services| {
        services
            .iter()
            .map(|service| ServiceView {
                name: service.name().to_owned(),
                dir: service.dir().to_path_buf(),
                enabled: service.is_enabled(),
            })
            .collect()
    })
}

/// Resolves each registered stack quietly, without changing its generated
/// files, keeping only backup labels and mounts. A Compose error belongs to
/// its stack.
///
/// # Errors
///
/// Returns an error if a registered stack or its service directories cannot be read.
pub fn backup_view(config: &Config) -> Result<Vec<StackView>> {
    config
        .stacks()
        .iter()
        .map(|(name, root)| {
            let stack = Stack::open(root)?;
            let services = backup_services(root)?;
            let compose = Deployment::new(name, &stack, config)
                .quiet()
                .resolved_for_backup()
                .and_then(|value| {
                    compose::check_default_network(&value)?;
                    Ok(project(&value))
                });
            Ok(StackView {
                name: name.clone(),
                root: root.clone(),
                services,
                compose,
            })
        })
        .collect()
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
                        read_only: mount["read_only"].as_bool().unwrap_or_default(),
                    }),
                    Some("volume") => projected.volumes.push(source.to_owned()),
                    _ => {}
                }
            }
            projected
        })
        .collect()
}

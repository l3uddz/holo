//! Host bind-mount paths that must exist before `docker compose up`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde_json::Value;
use tracing::{debug, info};

/// Bind-mount sources strictly inside `data_dir`, from
/// `docker compose config --format json`.
pub(crate) fn bind_sources(config_json: &str, data_dir: &Path) -> Result<BTreeSet<PathBuf>> {
    let config: Value =
        serde_json::from_str(config_json).context("failed to parse `docker compose config`")?;
    let volumes = config
        .get("services")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|services| services.values())
        .filter_map(|service| service.get("volumes").and_then(Value::as_array))
        .flatten();
    Ok(volumes
        .filter(|volume| volume.get("type").and_then(Value::as_str) == Some("bind"))
        .filter_map(|volume| volume.get("source").and_then(Value::as_str))
        .map(PathBuf::from)
        .filter(|source| source.starts_with(data_dir) && source != data_dir)
        .collect())
}

/// Creates missing paths. A missing path whose last component contains a dot
/// is treated as a file mount, so only its parent is created.
pub(crate) fn ensure(paths: &BTreeSet<PathBuf>) -> Result<()> {
    for path in paths {
        // Anything already there (file, dir, socket, symlink) is left alone.
        if fs::symlink_metadata(path).is_ok() {
            debug!("exists: {}", path.display());
            continue;
        }
        let dir = if looks_like_file(path) {
            path.parent().unwrap_or(path)
        } else {
            path
        };
        if !dir.is_dir() {
            info!("creating {}", dir.display());
            fs::create_dir_all(dir)
                .with_context(|| format!("failed to create {}", dir.display()))?;
        }
    }
    Ok(())
}

fn looks_like_file(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().contains('.'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn extracts_prefixed_bind_sources_only() {
        let json = r#"{"services":{
            "a":{"volumes":[
                {"type":"bind","source":"/opt/a","target":"/data"},
                {"type":"bind","source":"/var/run/docker.sock","target":"/s"},
                {"type":"volume","source":"/opt/named","target":"/v"},
                {"type":"bind","source":"/opt","target":"/all"},
                {"type":"bind","source":"/optional/x","target":"/x"}
            ]},
            "b":{"volumes":[{"type":"bind","source":"/opt/b/config.yml","target":"/c"}]},
            "c":{}
        }}"#;
        let sources = bind_sources(json, Path::new("/opt")).unwrap();
        assert_eq!(
            sources.into_iter().collect::<Vec<_>>(),
            [PathBuf::from("/opt/a"), PathBuf::from("/opt/b/config.yml")]
        );
    }

    #[test]
    fn tolerates_configs_without_services() {
        assert!(bind_sources("{}", Path::new("/opt")).unwrap().is_empty());
        assert!(bind_sources("not json", Path::new("/opt")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn leaves_existing_special_files_alone() {
        let tmp = TempDir::new().unwrap();
        let link = tmp.path().join("dangling");
        std::os::unix::fs::symlink(tmp.path().join("missing"), &link).unwrap();
        ensure(&BTreeSet::from([link.clone()])).unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn creates_dirs_and_file_parents() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("data/nested");
        let file = tmp.path().join("cfg/app.conf");
        ensure(&BTreeSet::from([dir.clone(), file.clone()])).unwrap();
        assert!(dir.is_dir());
        assert!(file.parent().unwrap().is_dir());
        assert!(!file.exists());
    }
}

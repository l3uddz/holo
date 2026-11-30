//! Host bind-mount paths that must exist before `docker compose up`.

use std::collections::BTreeSet;
use std::fs::{self, DirBuilder};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use holo_log::step;
use serde_json::Value;
use tracing::debug;

/// Bind-mount sources strictly inside `data_dir`, from the resolved
/// configuration (`docker compose config --format json`).
pub(crate) fn bind_sources(config: &Value, data_dir: &Path) -> BTreeSet<PathBuf> {
    let volumes = config
        .get("services")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|services| services.values())
        .filter_map(|service| service.get("volumes").and_then(Value::as_array))
        .flatten();
    volumes
        .filter(|volume| volume.get("type").and_then(Value::as_str) == Some("bind"))
        .filter_map(|volume| volume.get("source").and_then(Value::as_str))
        .map(PathBuf::from)
        .filter(|source| source.starts_with(data_dir) && source != data_dir)
        .collect()
}

/// Mode of the directories holo creates: no access for other users. The
/// umask and a default ACL on the parent may only narrow it.
const DIR_MODE: u32 = 0o750;

/// Creates missing paths. A missing path whose last component contains a dot
/// is treated as a file mount, so only its parent is created. Each directory
/// holo creates, parents included, gets [`DIR_MODE`] from the kernel, so a
/// setgid bit on its parent still passes on.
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
            step!("creating {}", dir.display());
            DirBuilder::new()
                .recursive(true)
                .mode(DIR_MODE)
                .create(dir)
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
        let config = serde_json::json!({"services":{
            "a":{"volumes":[
                {"type":"bind","source":"/opt/a","target":"/data"},
                {"type":"bind","source":"/var/run/docker.sock","target":"/s"},
                {"type":"volume","source":"/opt/named","target":"/v"},
                {"type":"bind","source":"/opt","target":"/all"},
                {"type":"bind","source":"/optional/x","target":"/x"}
            ]},
            "b":{"volumes":[{"type":"bind","source":"/opt/b/config.yml","target":"/c"}]},
            "c":{}
        }});
        let sources = bind_sources(&config, Path::new("/opt"));
        assert_eq!(
            sources.into_iter().collect::<Vec<_>>(),
            [PathBuf::from("/opt/a"), PathBuf::from("/opt/b/config.yml")]
        );
    }

    #[test]
    fn tolerates_configs_without_services() {
        let config = serde_json::json!({});
        assert!(bind_sources(&config, Path::new("/opt")).is_empty());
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

    use std::os::unix::fs::PermissionsExt as _;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode()
    }

    #[test]
    fn new_dirs_and_their_new_parents_are_private() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("app/config");
        ensure(&BTreeSet::from([dir.clone()])).unwrap();
        // Whatever the test's umask, nothing for others and no group write.
        for path in [&dir, &tmp.path().join("app")] {
            assert_eq!(
                mode(path) & 0o027,
                0,
                "{}: {:o}",
                path.display(),
                mode(path)
            );
            assert_eq!(mode(path) & 0o700, 0o700, "{}", path.display());
        }
    }

    #[test]
    fn existing_dirs_keep_their_mode() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("app");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        ensure(&BTreeSet::from([dir.clone()])).unwrap();
        assert_eq!(mode(&dir) & 0o7777, 0o755);
    }

    #[test]
    fn a_setgid_parent_passes_its_bit_on() {
        let tmp = TempDir::new().unwrap();
        let data = tmp.path().join("data");
        fs::create_dir(&data).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o2770)).unwrap();
        let dir = data.join("app");
        ensure(&BTreeSet::from([dir.clone()])).unwrap();
        assert_eq!(mode(&dir) & 0o2000, 0o2000, "{:o}", mode(&dir));
        assert_eq!(mode(&dir) & 0o027, 0, "{:o}", mode(&dir));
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

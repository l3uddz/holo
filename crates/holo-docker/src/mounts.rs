//! Host bind-mount paths that must exist before `docker compose up`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result};
use holo_log::detail;
use serde_json::Value;

use crate::compose;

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
        .map(|source| PathBuf::from(compose::unescape(source)))
        .filter(|source| {
            source.starts_with(data_dir)
                && source != data_dir
                && !source
                    .components()
                    .any(|component| component == Component::ParentDir)
        })
        .collect()
}

/// Mode of the directories holo creates: no access for other users. The
/// umask and a default ACL on the parent may only narrow it.
const DIR_MODE: u32 = 0o750;

/// How many paths [`ensure`] created, and how many existed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Report {
    pub(crate) created: usize,
    pub(crate) existed: usize,
}

/// Creates missing paths, and lists each path it checked as a detail line:
/// `created <dir>` or `exists  <path>`. A missing path whose last component
/// contains a dot is treated as a file mount, so only its parent is
/// created. Each directory holo creates, parents included, gets
/// [`DIR_MODE`] from the kernel, so a setgid bit on its parent still passes
/// on.
pub(crate) fn ensure(sources: &BTreeSet<PathBuf>) -> Result<Report> {
    let mut report = Report::default();
    for (path, exists) in checks(sources)? {
        if exists {
            detail!("exists  {}", path.display());
            report.existed += 1;
        } else {
            create(&path)?;
            detail!("created {}", path.display());
            report.created += 1;
        }
    }
    Ok(report)
}

/// Each path to check, once, in byte order, with whether it exists: a
/// source that is already there (file, dir, socket, symlink), else the
/// directory it needs. Every path is looked at before holo creates any, so
/// a parent created for one source never shows as existing for another.
fn checks(sources: &BTreeSet<PathBuf>) -> Result<BTreeMap<PathBuf, bool>> {
    let mut checks = BTreeMap::new();
    for source in sources {
        match fs::symlink_metadata(source) {
            Ok(_) => {
                checks.insert(source.clone(), true);
                continue;
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| format!("failed to inspect {}", source.display()));
            }
        }
        let dir = if looks_like_file(source) {
            source.parent().unwrap_or(source)
        } else {
            source
        };
        if !checks.contains_key(dir) {
            checks.insert(dir.to_path_buf(), dir_exists(dir)?);
        }
    }
    Ok(checks)
}

fn dir_exists(dir: &Path) -> Result<bool> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => Ok(meta.file_type().is_dir() || meta.file_type().is_symlink()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("failed to inspect {}", dir.display())),
    }
}

fn create(dir: &Path) -> Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(DIR_MODE)
        .create(dir)
        .with_context(|| format!("failed to create {}", dir.display()))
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
    fn reads_a_doubled_dollar_sign_as_one() {
        let config = serde_json::json!({"services":{"a":{"volumes":[
            {"type":"bind","source":"/opt/da$$ta/a","target":"/data"}
        ]}}});
        assert_eq!(
            bind_sources(&config, Path::new("/opt/da$ta"))
                .into_iter()
                .collect::<Vec<_>>(),
            [PathBuf::from("/opt/da$ta/a")]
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
    fn reports_each_path_once() {
        let tmp = TempDir::new().unwrap();
        let existing = tmp.path().join("db");
        fs::create_dir(&existing).unwrap();
        let file = tmp.path().join("db/app.conf");
        fs::write(&file, "").unwrap();
        let sources = BTreeSet::from([
            tmp.path().join("app/config"),
            existing.clone(),
            file,
            tmp.path().join("db/other.conf"),
        ]);
        // `db` is the existing dir, and the dir of the missing file.
        assert_eq!(
            ensure(&sources).unwrap(),
            Report {
                created: 1,
                existed: 2
            }
        );
    }

    #[test]
    fn a_parent_made_for_one_source_is_created_not_existing() {
        let tmp = TempDir::new().unwrap();
        // `app/a.conf` sorts before `app/config`, whose parent is `app`.
        let sources =
            BTreeSet::from([tmp.path().join("app/a.conf"), tmp.path().join("app/config")]);
        assert_eq!(
            ensure(&sources).unwrap(),
            Report {
                created: 2,
                existed: 0
            }
        );
        let sources = BTreeSet::from([tmp.path().join("b/config"), tmp.path().join("b/z.conf")]);
        assert_eq!(
            ensure(&sources).unwrap(),
            Report {
                created: 2,
                existed: 0
            }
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

    #[test]
    fn ignores_bind_sources_containing_parent_dir_components() {
        let config = serde_json::json!({"services":{"a":{"volumes":[
            {"type":"bind","source":"/opt/../etc/shadow","target":"/s"},
            {"type":"bind","source":"/opt/app/../other","target":"/o"},
            {"type":"bind","source":"/opt/app/data","target":"/d"}
        ]}}});
        assert_eq!(
            bind_sources(&config, Path::new("/opt"))
                .into_iter()
                .collect::<Vec<_>>(),
            [PathBuf::from("/opt/app/data")]
        );
    }

    #[cfg(unix)]
    #[test]
    fn preserves_dangling_symlink_parent_for_file_mounts() {
        let tmp = TempDir::new().unwrap();
        let link = tmp.path().join("app");
        std::os::unix::fs::symlink(tmp.path().join("unmounted"), &link).unwrap();

        // Both the symlink itself and a file mount beneath it.
        let report = ensure(&BTreeSet::from([link.clone(), link.join("app.conf")])).unwrap();
        assert_eq!(
            report,
            Report {
                created: 0,
                existed: 1
            }
        );
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        // File mount beneath the dangling symlink alone.
        let report = ensure(&BTreeSet::from([link.join("other.conf")])).unwrap();
        assert_eq!(
            report,
            Report {
                created: 0,
                existed: 1
            }
        );
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[cfg(unix)]
    #[test]
    fn propagates_permission_denied_when_checking_sources() {
        let tmp = TempDir::new().unwrap();
        let locked = tmp.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::symlink_metadata(locked.join("child"))
            .err()
            .is_some_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            // Root bypasses directory search permission checks.
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
            return;
        }
        let result = ensure(&BTreeSet::from([locked.join("child")]));
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        let err = result.unwrap_err().to_string();
        assert!(err.contains("failed to inspect"), "{err}");
    }

    #[test]
    fn checks_and_dir_exists_propagate_non_not_found_errors() {
        let tmp = TempDir::new().unwrap();
        let blocker = tmp.path().join("blocker");
        fs::write(&blocker, "").unwrap();

        let err = checks(&BTreeSet::from([blocker.join("sub.conf")]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("failed to inspect"), "{err}");

        let err = dir_exists(&blocker.join("child")).unwrap_err().to_string();
        assert!(err.contains("failed to inspect"), "{err}");
    }
}

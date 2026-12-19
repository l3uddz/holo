//! `holo plugin add`, `ls` and `rm`. Each change to a plugin is one rename
//! in the plugins directory, so a plugin is installed or absent, never half.

use std::fs;
use std::io::{self, ErrorKind, Write as _};
use std::path::Path;

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::{BackupLock, Config};
use holo_log::{done, note};
use holo_release::{Client, Version};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use rustix::io::Errno;
use serde::Serialize;

use crate::install::{self, EXECUTABLE, RECORD};
use crate::plugins::{self, Installed, State};
use crate::release;
use crate::update;

/// Installs the latest release of `holo-<name>` from `repo`.
pub(crate) fn add(
    config: &Config,
    version: &str,
    builtins: &[String],
    name: &str,
    repo: &str,
) -> Result<()> {
    release::check_target()?;
    check_name(name, builtins)?;
    holo_config::check_repository(repo)?;
    let dir = plugins::require_dir()?;
    let _lock = BackupLock::take(config.path())?;
    let target = dir.join(name);
    match fs::symlink_metadata(&target) {
        Ok(_) => bail!("plugin `{name}` is already installed"),
        Err(err) if err.kind() == ErrorKind::NotFound => (),
        Err(err) => {
            return Err(err).with_context(|| format!("failed to inspect {}", target.display()));
        }
    }
    let client = Client::new(config, version)?;
    let release = client.latest(repo)?;
    let version = Version::from_tag(&release.tag).with_context(|| {
        format!(
            "the latest release of {repo} has the tag `{}`, which is not vMAJOR.MINOR.PATCH",
            release.tag
        )
    })?;
    let binary = update::fetch(&client, repo, &release, &format!("holo-{name}"))?;
    let installed = Installed {
        repo: repo.to_owned(),
        version,
    };
    place(&dir, name, &binary, &installed)?;
    done!("installed plugin `{name}` {version} from {repo}");
    Ok(())
}

fn check_plugin_name(name: &str) -> Result<()> {
    ensure!(
        plugins::is_plugin_name(name),
        "invalid plugin name `{name}`: use only ASCII letters, digits, `-` and `_`, and don't start with `-`"
    );
    Ok(())
}

fn check_name(name: &str, builtins: &[String]) -> Result<()> {
    check_plugin_name(name)?;
    ensure!(
        !builtins.iter().any(|builtin| builtin == name),
        "`{name}` is a built-in command"
    );
    Ok(())
}

/// Writes the plugin into a staging directory and renames that to `name`,
/// which fails when `name` appeared in the meantime.
fn place(dir: &Path, name: &str, binary: &[u8], installed: &Installed) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    let staging = tempfile::Builder::new()
        .prefix(&format!(".{name}.add-"))
        .tempdir_in(dir)
        .with_context(|| install::not_writable(dir))?;
    install::write(&plugins::binary(staging.path(), name), binary, EXECUTABLE)?;
    install::write(
        &staging.path().join(plugins::RECORD),
        installed.record().as_bytes(),
        RECORD,
    )?;
    rename_into_place(staging.path(), &dir.join(name), name)?;
    // The rename moved the staging directory, so there is nothing to delete.
    let _ = staging.keep();
    holo_sys::fs::sync_dir(dir)
}

fn rename_into_place(staging: &Path, target: &Path, name: &str) -> Result<()> {
    match renameat_with(CWD, staging, CWD, target, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        Err(Errno::EXIST | Errno::NOTEMPTY) => bail!("plugin `{name}` is already installed"),
        Err(err) => Err(io::Error::from(err))
            .with_context(|| format!("failed to install plugin in {}", target.display())),
    }
}

#[derive(Serialize)]
struct PluginEntry {
    name: String,
    state: &'static str,
    repo: Option<String>,
    version: Option<String>,
}

/// Prints every managed plugin.
pub(crate) fn ls(json: bool) -> Result<()> {
    let plugins = plugins::list(&plugins::require_dir()?)?;
    if json {
        let entries: Vec<_> = plugins
            .into_iter()
            .map(|(name, state)| match state {
                State::Installed(installed, _) => PluginEntry {
                    name,
                    state: "installed",
                    repo: Some(installed.repo),
                    version: Some(installed.version.to_string()),
                },
                State::Broken(_) => PluginEntry {
                    name,
                    state: "broken",
                    repo: None,
                    version: None,
                },
            })
            .collect();
        let mut out = io::stdout().lock();
        serde_json::to_writer_pretty(&mut out, &entries)
            .context("failed to write JSON to stdout")?;
        writeln!(out)?;
        return Ok(());
    }
    if plugins.is_empty() {
        let message = plugins::NO_PLUGINS;
        note!("{message}; add one with `holo plugin add <name> <owner/repo>`");
        return Ok(());
    }
    let rows: Vec<Vec<String>> = plugins
        .into_iter()
        .map(|(name, state)| match state {
            State::Installed(installed, _) => {
                vec![name, installed.repo, installed.version.to_string()]
            }
            State::Broken(_) => vec![name, "broken".to_owned()],
        })
        .collect();
    crate::print_table(&rows)
}

/// Removes plugin `name`, installed or broken, in one rename.
pub(crate) fn rm(config: &Config, name: &str) -> Result<()> {
    check_plugin_name(name)?;
    let dir = plugins::require_dir()?;
    let _lock = BackupLock::take(config.path())?;
    let target = dir.join(name);
    let meta = match fs::symlink_metadata(&target) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            bail!("plugin `{name}` is not installed; see `holo plugin ls`");
        }
        Err(err) => {
            return Err(err).with_context(|| format!("failed to inspect {}", target.display()));
        }
    };
    if meta.is_dir() {
        let trash = tempfile::Builder::new()
            .prefix(&format!(".{name}.rm-"))
            .tempdir_in(&dir)
            .with_context(|| install::not_writable(&dir))?;
        // Renaming onto the new, empty directory replaces it.
        fs::rename(&target, trash.path())
            .with_context(|| format!("failed to remove {}", target.display()))?;
        trash
            .close()
            .with_context(|| format!("failed to delete the files of plugin `{name}`"))?;
    } else {
        fs::remove_file(&target)
            .with_context(|| format!("failed to remove {}", target.display()))?;
    }
    holo_sys::fs::sync_dir(&dir)?;
    done!("removed plugin `{name}`");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed() -> Installed {
        Installed {
            repo: "example/holo-backup".to_owned(),
            version: Version::parse("1.2.0").unwrap(),
        }
    }

    #[test]
    fn places_a_plugin_in_one_rename() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("plugins");
        place(&dir, "backup", b"#!/bin/sh\n", &installed()).unwrap();
        assert_eq!(
            plugins::read(&dir, "backup").unwrap(),
            Some(State::Installed(
                installed(),
                install::file_id(&dir.join("backup")).unwrap()
            ))
        );
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["backup"]);

        let err = place(&dir, "backup", b"other", &installed()).unwrap_err();
        assert!(err.to_string().contains("already installed"), "{err}");
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["backup"]);
    }

    #[test]
    fn an_empty_plugin_directory_is_preserved() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("backup");
        fs::create_dir(&target).unwrap();
        let err = place(tmp.path(), "backup", b"binary", &installed()).unwrap_err();
        assert_eq!(err.to_string(), "plugin `backup` is already installed");
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_failed_rename_reports_the_directory_and_cause() {
        let tmp = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir_in(tmp.path()).unwrap();
        let target = tmp.path().join("missing/backup");
        let err = rename_into_place(staging.path(), &target, "backup").unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("failed to install plugin in {}", target.display())
        );
        assert_eq!(
            err.downcast_ref::<io::Error>().unwrap().kind(),
            ErrorKind::NotFound
        );
    }

    #[test]
    fn checks_names() {
        let builtins = ["docker".to_owned(), "help".to_owned()];
        check_name("backup", &builtins).unwrap();
        for name in ["docker", "help", "a.b", "-x", ""] {
            assert!(check_name(name, &builtins).is_err(), "{name}");
        }
    }

    #[test]
    fn rm_validates_plugin_name_before_accessing_filesystem() {
        let tmp = tempfile::tempdir().unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        for name in ["../other", ".hidden", "-x", "a/b", ""] {
            let err = rm(&config, name).unwrap_err().to_string();
            assert!(err.contains("invalid plugin name"), "{name}: {err}");
        }
    }
}

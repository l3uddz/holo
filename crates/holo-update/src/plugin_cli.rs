//! `holo plugin add`, `ls` and `rm`. Each change to a plugin is one rename
//! in the plugins directory, so a plugin is installed or absent, never half.

use std::fs;
use std::path::Path;

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::{BackupLock, Config};
use holo_log::{done, note};

use crate::github::Client;
use crate::install::{self, EXECUTABLE, RECORD};
use crate::plugins::{self, Installed, State};
use crate::release::{self, Version};
use crate::{table, update};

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
    plugins::check_repo(repo)?;
    let dir = plugins::require_dir()?;
    let _lock = BackupLock::take(config.path())?;
    ensure!(
        fs::symlink_metadata(dir.join(name)).is_err(),
        "plugin `{name}` is already installed"
    );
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

fn check_name(name: &str, builtins: &[String]) -> Result<()> {
    ensure!(
        plugins::is_plugin_name(name),
        "invalid plugin name `{name}`: use only ASCII letters, digits, `-` and `_`, and don't start with `-`"
    );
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
    let target = dir.join(name);
    if fs::rename(staging.path(), &target).is_err() {
        bail!("plugin `{name}` is already installed");
    }
    // The rename moved the staging directory, so there is nothing to delete.
    let _ = staging.keep();
    install::sync_dir(dir)
}

/// Prints every managed plugin.
pub(crate) fn ls() -> Result<()> {
    let plugins = plugins::list(&plugins::require_dir()?)?;
    if plugins.is_empty() {
        let message = plugins::NO_PLUGINS;
        note!("{message}; add one with `holo plugin add <name> <owner/repo>`");
        return Ok(());
    }
    let rows: Vec<Vec<String>> = plugins
        .into_iter()
        .map(|(name, state)| match state {
            State::Installed(installed) => {
                vec![name, installed.repo, installed.version.to_string()]
            }
            State::Broken(_) => vec![name, "broken".to_owned()],
        })
        .collect();
    table::print(&rows)
}

/// Removes plugin `name`, installed or broken, in one rename.
pub(crate) fn rm(config: &Config, name: &str) -> Result<()> {
    let dir = plugins::require_dir()?;
    let _lock = BackupLock::take(config.path())?;
    let target = dir.join(name);
    let meta = fs::symlink_metadata(&target)
        .ok()
        .filter(|_| plugins::is_plugin_name(name))
        .with_context(|| format!("plugin `{name}` is not installed; see `holo plugin ls`"))?;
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
    install::sync_dir(&dir)?;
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
            Some(State::Installed(installed()))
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
    fn checks_names() {
        let builtins = ["docker".to_owned(), "help".to_owned()];
        check_name("backup", &builtins).unwrap();
        for name in ["docker", "help", "a.b", "-x", ""] {
            assert!(check_name(name, &builtins).is_err(), "{name}");
        }
    }
}

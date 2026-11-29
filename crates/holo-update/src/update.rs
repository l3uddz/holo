//! `holo update`: holo first, then every managed plugin in name order.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use holo_config::Config;
use tracing::{debug, error, info, warn};

use crate::github::{Client, RateLimited};
use crate::install::{self, EXECUTABLE};
use crate::plugins::{self, Installed, State};
use crate::release::{self, ARCHIVE_LIMIT, Release, SUMS_LIMIT, Version};
use crate::table;

/// The repository of holo itself.
const HOLO_REPO: &str = "l3uddz/holo";

/// Where a new binary goes.
enum Dest {
    /// The file holo runs from.
    Holo,
    /// A managed plugin's directory.
    Plugin(PathBuf),
}

/// One thing to update.
struct Target<'a> {
    name: &'a str,
    repo: &'a str,
    binary: String,
    installed: Version,
    dest: Dest,
}

/// What the latest release means for an installed version.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Newer(Version),
    Current,
    Invalid,
}

fn decide(release: &Release, installed: Version) -> Outcome {
    match Version::from_tag(&release.tag) {
        Some(latest) if latest > installed => Outcome::Newer(latest),
        Some(_) => Outcome::Current,
        None => Outcome::Invalid,
    }
}

/// Runs `holo update`, or `holo update --check` when `check`. Returns 1 when
/// any plugin failed.
pub(crate) fn run(config: &Config, version: &str, check: bool) -> Result<ExitCode> {
    release::check_target()?;
    let installed =
        Version::parse(version).with_context(|| format!("invalid holo version `{version}`"))?;
    let client = Client::new(config, version)?;
    let holo = Target {
        name: "holo",
        repo: HOLO_REPO,
        binary: "holo".to_owned(),
        installed,
        dest: Dest::Holo,
    };
    let mut rows = vec![step(&client, &holo, check)?];
    let failed = update_plugins(&client, check, &mut rows)?;
    if check {
        table::print(&rows)?;
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// Updates each managed plugin, logging an error for each that fails. A rate
/// limit stops them all.
fn update_plugins(client: &Client, check: bool, rows: &mut Vec<Vec<String>>) -> Result<bool> {
    let Some(dir) = plugins::dir(|name| std::env::var_os(name)) else {
        debug!("no plugins directory, so no plugins to update");
        return Ok(false);
    };
    let mut failed = false;
    for (name, state) in plugins::list(&dir)? {
        let result = match state {
            State::Installed(installed) => plugin_step(client, &dir, &name, &installed, check),
            State::Broken(_) if check => Ok(vec![name.clone(), "broken".to_owned()]),
            State::Broken(reason) => Err(plugins::broken(&name, &reason)),
        };
        match result {
            Ok(row) => rows.push(row),
            Err(err) if err.downcast_ref::<RateLimited>().is_some() => return Err(err),
            Err(err) => {
                error!("plugin `{name}`: {err:#}");
                failed = true;
            }
        }
    }
    Ok(failed)
}

fn plugin_step(
    client: &Client,
    dir: &std::path::Path,
    name: &str,
    installed: &Installed,
    check: bool,
) -> Result<Vec<String>> {
    let target = Target {
        name,
        repo: &installed.repo,
        binary: format!("holo-{name}"),
        installed: installed.version,
        dest: Dest::Plugin(dir.join(name)),
    };
    step(client, &target, check)
}

/// Checks one target and installs its newer release unless `check`. Returns
/// its row for `--check`.
fn step(client: &Client, target: &Target<'_>, check: bool) -> Result<Vec<String>> {
    let release = client.latest(target.repo)?;
    let (name, installed) = (target.name, target.installed);
    let status = match decide(&release, installed) {
        Outcome::Current => {
            info!("{name} {installed} is up to date");
            "up to date".to_owned()
        }
        Outcome::Invalid => {
            warn!(
                "{name}: skipping the release tag `{}`, which is not vMAJOR.MINOR.PATCH",
                release.tag
            );
            format!("invalid tag {}", release.tag)
        }
        Outcome::Newer(latest) if check => format!("-> {latest}"),
        Outcome::Newer(latest) => {
            install(client, target, &release, latest)?;
            info!("updated {name} from {installed} to {latest}");
            format!("-> {latest}")
        }
    };
    Ok(vec![name.to_owned(), installed.to_string(), status])
}

fn install(client: &Client, target: &Target<'_>, release: &Release, latest: Version) -> Result<()> {
    let bytes = fetch(client, target.repo, release, &target.binary)?;
    match &target.dest {
        Dest::Holo => install::write(&install::current_exe()?, &bytes, EXECUTABLE),
        Dest::Plugin(plugin_dir) => {
            install::write(
                &plugins::binary(plugin_dir, target.name),
                &bytes,
                EXECUTABLE,
            )?;
            let record = Installed {
                repo: target.repo.to_owned(),
                version: latest,
            };
            install::write(
                &plugin_dir.join(plugins::RECORD),
                record.record().as_bytes(),
                install::RECORD,
            )
        }
    }
}

/// Downloads and checks the archive of `binary`, and takes the binary out.
pub(crate) fn fetch(
    client: &Client,
    repo: &str,
    release: &Release,
    binary: &str,
) -> Result<Vec<u8>> {
    let assets = release::assets(release, binary)?;
    let archive = client.download(repo, assets.archive, ARCHIVE_LIMIT)?;
    let sums = client.download(repo, assets.sums, SUMS_LIMIT)?;
    release::check_sum(&sums, &assets.archive.name, &archive)?;
    release::extract(&archive, binary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str) -> Release {
        Release {
            tag: tag.to_owned(),
            assets: Vec::new(),
        }
    }

    #[test]
    fn decides_by_version() {
        let installed = Version::parse("0.2.0").unwrap();
        assert_eq!(
            decide(&release("v0.3.0"), installed),
            Outcome::Newer(Version::parse("0.3.0").unwrap())
        );
        assert_eq!(decide(&release("v0.2.0"), installed), Outcome::Current);
        assert_eq!(decide(&release("v0.1.9"), installed), Outcome::Current);
        assert_eq!(decide(&release("release-7"), installed), Outcome::Invalid);
    }
}

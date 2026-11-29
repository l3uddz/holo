//! `holo update`: holo first, then every managed plugin in name order, then
//! the managed template files.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use holo_config::Config;
use holo_docker::{TemplateReport, TemplateStatus, update_templates};
use tracing::{debug, error, info, warn};

use crate::github::{Client, RateLimited};
use crate::install::{self, EXECUTABLE, Exe, FileId};
use crate::plugins::{self, Installed, State};
use crate::release::{self, ARCHIVE_LIMIT, Release, SUMS_LIMIT, Version};
use crate::table;

/// The repository of holo itself.
const HOLO_REPO: &str = "l3uddz/holo";

/// Where a new binary goes, as found before any download, so the install can
/// check that nobody replaced it meanwhile.
enum Dest {
    /// The file holo runs from; `None` for `--check`, which installs nothing.
    Holo(Option<Exe>),
    /// A managed plugin's directory.
    Plugin { dir: PathBuf, id: FileId },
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

/// Runs `holo update`, or `holo update --check` when `check`. `force`
/// rewrites edited template files. Returns 1 when any plugin or template
/// file failed.
pub(crate) fn run(config: &Config, version: &str, check: bool, force: bool) -> Result<ExitCode> {
    release::check_target()?;
    let installed =
        Version::parse(version).with_context(|| format!("invalid holo version `{version}`"))?;
    let exe = if check {
        None
    } else {
        Some(install::current_exe()?)
    };
    let client = Client::new(config, version)?;
    let holo = Target {
        name: "holo",
        repo: HOLO_REPO,
        binary: "holo".to_owned(),
        installed,
        dest: Dest::Holo(exe),
    };
    let mut rows = vec![step(&client, &holo, check)?];
    let plugins_failed = update_plugins(&client, check, &mut rows)?;
    let templates = update_templates(config, check, force);
    rows.extend(template_rows(&templates));
    let failed = plugins_failed || templates.failed;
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
        let version = match &state {
            State::Installed(installed) => installed.version.to_string(),
            State::Broken(_) => String::new(),
        };
        match plugin_step(client, &dir, &name, state, check) {
            Ok(row) => rows.push(row),
            Err(err) if err.downcast_ref::<RateLimited>().is_some() => return Err(err),
            Err(err) => {
                error!("plugin `{name}`: {err:#}");
                failed = true;
                if check {
                    rows.push(vec![name, version, "failed".to_owned()]);
                }
            }
        }
    }
    Ok(failed)
}

/// The `--check` rows of the template files.
fn template_rows(report: &TemplateReport) -> impl Iterator<Item = Vec<String>> + '_ {
    report.services.iter().map(|service| {
        let id = service.id.clone();
        let status = match service.status {
            TemplateStatus::UpToDate => "up to date".to_owned(),
            TemplateStatus::Update(to) | TemplateStatus::Updated(to) => format!("-> {to}"),
            TemplateStatus::Edited(_) => "edited".to_owned(),
            TemplateStatus::Unknown => "unknown template".to_owned(),
            TemplateStatus::Failed => return vec![id, "failed".to_owned()],
        };
        match &service.current {
            Some((template, version)) => vec![id, format!("{template} {version}"), status],
            None => vec![id, "failed".to_owned()],
        }
    })
}

fn plugin_step(
    client: &Client,
    dir: &Path,
    name: &str,
    state: State,
    check: bool,
) -> Result<Vec<String>> {
    let installed = match state {
        State::Installed(installed) => installed,
        State::Broken(_) if check => return Ok(vec![name.to_owned(), "broken".to_owned()]),
        State::Broken(reason) => return Err(plugins::broken(name, &reason)),
    };
    let plugin_dir = dir.join(name);
    let id = install::file_id(&plugin_dir)
        .with_context(|| format!("cannot read {}", plugin_dir.display()))?;
    let target = Target {
        name,
        repo: &installed.repo,
        binary: format!("holo-{name}"),
        installed: installed.version,
        dest: Dest::Plugin {
            dir: plugin_dir,
            id,
        },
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
        Dest::Holo(exe) => {
            let exe = exe
                .as_ref()
                .context("holo update --check installs nothing")?;
            install::check_unchanged(&exe.path, exe.id, "holo")?;
            install::write(&exe.path, &bytes, EXECUTABLE)
        }
        Dest::Plugin { dir, id } => {
            // A plugin removed and added again during the download is a new
            // directory, which this update must not overwrite.
            install::check_unchanged(dir, *id, &format!("plugin `{}`", target.name))?;
            install::write(&plugins::binary(dir, target.name), &bytes, EXECUTABLE)?;
            let record = Installed {
                repo: target.repo.to_owned(),
                version: latest,
            };
            install::write(
                &dir.join(plugins::RECORD),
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

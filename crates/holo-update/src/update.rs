//! `holo update`: holo first, then every managed plugin in name order, then
//! the managed template files, then holo's guidance blocks in `AGENTS.md`.

use std::ffi::OsStr;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context as _, Result, ensure};
use holo_agent::guidance::{self, GuidanceReport, GuidanceStatus};
use holo_config::{BackupLock, Config};
use holo_log::{done, note, step};
use holo_release::{Client, RateLimited, Release, Version};
use holo_templates::{TemplateReport, TemplateStatus, update_templates};
use tracing::{debug, error, warn};

use crate::install::{self, EXECUTABLE, Exe, FileId};
use crate::plugins::{self, Installed, State};
use crate::release::{self, ARCHIVE_LIMIT};

/// The repository of holo itself.
const HOLO_REPO: &str = "l3uddz/holo";

/// Set to the installed version when a holo that replaced itself runs the
/// new binary to finish the update.
const HANDOFF: &str = "HOLO_UPDATE_HANDOFF";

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
/// rewrites edited template files. Returns 1 when any plugin, template
/// file or agent guidance file failed.
pub(crate) fn run(config: &Config, version: &str, check: bool, force: bool) -> Result<ExitCode> {
    // The lock closes on exec. The new binary takes it again before resuming.
    let _lock = (!check)
        .then(|| BackupLock::take(config.path()))
        .transpose()?;
    release::check_target()?;
    let installed =
        Version::parse(version).with_context(|| format!("invalid holo version `{version}`"))?;
    let client = Client::new(config, version)?;
    let mut rows = vec![holo_step(&client, installed, check)?];
    let plugins_failed = update_plugins(&client, check, &mut rows)?;
    let templates = update_templates(config, &client, check, force);
    let guidance = guidance::refresh(config, check);
    let failed = plugins_failed || templates.failed || guidance.failed;
    if check {
        rows.extend(template_rows(&templates));
        rows.extend(guidance_rows(&guidance));
        crate::print_table(&rows)?;
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// Checks holo itself. After installing a newer release, it runs the new
/// binary in its place to update the plugins and templates, so the new
/// binary's templates apply; only a failure to start it returns.
fn holo_step(client: &Client, installed: Version, check: bool) -> Result<Vec<String>> {
    // Only an update hands off; --check never installs, so it ignores the
    // variable.
    if !check && let Some(expected) = std::env::var_os(HANDOFF) {
        resume(installed, &expected)?;
        return Ok(vec![
            "holo".to_owned(),
            installed.to_string(),
            "up to date".to_owned(),
        ]);
    }
    let exe = if check {
        None
    } else {
        Some(install::current_exe()?)
    };
    let holo = Target {
        name: "holo",
        repo: HOLO_REPO,
        binary: "holo".to_owned(),
        installed,
        dest: Dest::Holo(exe),
    };
    let (row, updated) = step(client, &holo, check)?;
    match (updated, &holo.dest) {
        (Some(latest), Dest::Holo(Some(exe))) => Err(hand_off(&exe.path, latest)),
        _ => Ok(row),
    }
}

/// Replaces this process with the new holo at `exe`, run with the same
/// arguments. Returns only when that fails.
fn hand_off(exe: &Path, version: Version) -> anyhow::Error {
    step!("running the new holo {version} to finish the update");
    let err = Command::new(exe)
        .args(std::env::args_os().skip(1))
        .env(HANDOFF, version.to_string())
        .exec();
    anyhow::Error::new(err).context(format!(
        "holo was updated to {version}, but running the new binary failed; run `holo update` \
         again"
    ))
}

/// Continues an update that the previous holo handed off, after checking
/// that this binary is the version it installed.
fn resume(installed: Version, expected: &OsStr) -> Result<()> {
    let expected = expected
        .to_str()
        .and_then(Version::parse)
        .with_context(|| format!("{HANDOFF} is not a version"))?;
    ensure!(
        expected == installed,
        "holo {expected} was installed, but its binary reports version {installed}; the \
         release is broken, so no plugin or template was updated"
    );
    note!("holo {installed} is installed; finishing the update");
    Ok(())
}

/// Updates each managed plugin, logging an error for each that fails. A rate
/// limit stops them all.
fn update_plugins(client: &Client, check: bool, rows: &mut Vec<Vec<String>>) -> Result<bool> {
    let Some(dir) = plugins::dir(|name| std::env::var_os(name)) else {
        debug!("no plugins directory, so no plugins to update");
        note!("{}", plugins::NO_PLUGINS);
        return Ok(false);
    };
    let plugins = plugins::list(&dir)?;
    if plugins.is_empty() {
        note!("{}", plugins::NO_PLUGINS);
    }
    let mut failed = false;
    for (name, state) in plugins {
        let version = match &state {
            State::Installed(installed, _) => installed.version.to_string(),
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
        let status = match &service.status {
            TemplateStatus::UpToDate => "up to date".to_owned(),
            TemplateStatus::Update(to) => format!("-> {to}"),
            TemplateStatus::Updated => "updated".to_owned(),
            TemplateStatus::Edited => "edited".to_owned(),
            TemplateStatus::Unknown => "unknown template".to_owned(),
            TemplateStatus::NotListed => "repository not listed".to_owned(),
            TemplateStatus::InvalidTag(tag) => format!("invalid tag {tag}"),
            TemplateStatus::NeedsAnswers => "needs answers".to_owned(),
            TemplateStatus::Failed => return vec![id, "failed".to_owned()],
        };
        match &service.current {
            Some((template, version)) => vec![id, format!("{template} {version}"), status],
            None => vec![id, "failed".to_owned()],
        }
    })
}

/// The `--check` rows of the guidance blocks.
fn guidance_rows(report: &GuidanceReport) -> impl Iterator<Item = Vec<String>> + '_ {
    report.files.iter().map(|file| {
        let path = file.path.display().to_string();
        let status = match file.status {
            GuidanceStatus::UpToDate | GuidanceStatus::Updated => "up to date".to_owned(),
            GuidanceStatus::Update(to) => format!("-> {to}"),
            GuidanceStatus::Failed => return vec![path, "failed".to_owned()],
        };
        match file.version {
            Some(version) => vec![path, format!("guidance {version}"), status],
            None => vec![path, "failed".to_owned()],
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
    let (installed, id) = match state {
        State::Installed(installed, id) => (installed, id),
        State::Broken(_) if check => return Ok(vec![name.to_owned(), "broken".to_owned()]),
        State::Broken(reason) => return Err(plugins::broken(name, &reason)),
    };
    let plugin_dir = dir.join(name);
    // An earlier plugin's download may have outlived this installation.
    // The installer checks the same identity again after our download.
    install::check_unchanged(&plugin_dir, id, &format!("plugin `{name}`"))?;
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
    step(client, &target, check).map(|(row, _)| row)
}

/// Checks one target and installs its newer release unless `check`. Returns
/// its row for `--check`, and the version it installed.
fn step(
    client: &Client,
    target: &Target<'_>,
    check: bool,
) -> Result<(Vec<String>, Option<Version>)> {
    let release = client.latest(target.repo)?;
    let (name, installed) = (target.name, target.installed);
    let mut updated = None;
    let status = match decide(&release, installed) {
        Outcome::Current => {
            // With --check, the table on stdout already says so.
            if check {
                debug!("{name} {installed} is up to date");
            } else {
                note!("{name} {installed} is up to date");
            }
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
            done!("updated {name} from {installed} to {latest}");
            updated = Some(latest);
            format!("-> {latest}")
        }
    };
    Ok((
        vec![name.to_owned(), installed.to_string(), status],
        updated,
    ))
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
    let archive =
        client.download_verified(repo, release, &release::archive_name(binary), ARCHIVE_LIMIT)?;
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

    proptest::proptest! {
        #[test]
        fn proptest_a_higher_major_or_minor_wins_even_when_lower_components_reset(
            major in 0..u32::MAX, minor in 0..u32::MAX, patch in 1..=u32::MAX,
            bump_major in proptest::bool::ANY,
        ) {
            let old = format!("{major}.{minor}.{patch}");
            let new = if bump_major {
                format!("{}.0.0", major + 1)
            } else {
                format!("{major}.{}.0", minor + 1)
            };
            let installed = Version::parse(&old).unwrap();
            let upgraded = Version::parse(&new).unwrap();
            assert_eq!(decide(&release(&format!("v{new}")), installed), Outcome::Newer(upgraded));
            assert_eq!(decide(&release(&format!("v{old}")), upgraded), Outcome::Current);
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

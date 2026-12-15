//! `holo docker templates check`: checks a folder of templates before its
//! repository releases them.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{ErrorKind, Read as _};
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context as _, Result, ensure};
use holo_config::Config;
use holo_log::done;
use tracing::{error, warn};

use crate::managed::{self, FIRST_LINE_LIMIT};
use crate::questions::Answers;
use crate::render;
use crate::repos::{COMPOSE, Contents, Files, MANIFEST, TEMPLATE_FILE_LIMIT, read_template};
use crate::template_check::ComposeFile;

/// The most combinations of answers that holo checks for one template.
const COMBINATIONS: usize = 256;

/// Checks each template in `folder` by the rules for a release, and logs
/// one line for a valid template and one error for each problem.
pub(crate) fn check(folder: &Path, config: &Config) -> Result<ExitCode> {
    let envs = config.exports();
    let mut found = false;
    let mut failed = false;
    for name in subfolders(folder)? {
        let dir = folder.join(&name);
        // A name that is not UTF-8 is invalid, also after this.
        let name = name.to_string_lossy();
        let Some(problems) = check_folder(&dir, &name, &envs) else {
            continue;
        };
        found = true;
        for problem in &problems {
            error!("template {name:?}: {problem}");
        }
        if problems.is_empty() {
            done!("template {name} is valid");
        }
        failed |= !problems.is_empty();
    }
    ensure!(
        found,
        "{} has no template: a folder with a {COMPOSE} and a {MANIFEST}",
        folder.display()
    );
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// The problems of the template in `dir`, or `None` when it holds no
/// template.
fn check_folder(dir: &Path, name: &str, envs: &[(String, String)]) -> Option<Vec<String>> {
    let files = Files {
        compose: read_file(dir, COMPOSE),
        manifest: read_file(dir, MANIFEST),
    };
    if files.compose.is_none() && files.manifest.is_none() {
        return None;
    }
    if dir.is_symlink() {
        return Some(vec![
            "it is a link, and a release holds only the link; use a folder".to_owned(),
        ]);
    }
    Some(
        read_template(name, files)
            .and_then(|template| problems(name, &template, envs))
            .unwrap_or_else(|err| vec![format!("{err:#}")]),
    )
}

/// The names of the direct subfolders, in byte order, also of links to one.
fn subfolders(folder: &Path) -> Result<BTreeSet<OsString>> {
    let cannot_read = || format!("cannot read {}", folder.display());
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(folder).with_context(cannot_read)? {
        let entry = entry.with_context(cannot_read)?;
        let path = entry.path();
        match path.metadata() {
            Ok(meta) if meta.is_dir() => {
                names.insert(entry.file_name());
            }
            Ok(_) => {}
            // A link to nothing holds no template.
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| format!("cannot read {}", path.display()));
            }
        }
    }
    Ok(names)
}

/// The text of a template's file, by the rules for a file of an archive, or
/// `None` when the folder has no such file.
fn read_file(dir: &Path, name: &str) -> Option<Result<String>> {
    let path = dir.join(name);
    let meta = match path.symlink_metadata() {
        Err(err) if err.kind() == ErrorKind::NotFound => return None,
        meta => meta,
    };
    let read = || {
        let meta = meta.with_context(|| format!("cannot read `{name}`"))?;
        ensure!(meta.is_file(), "`{name}` must be a regular file");
        ensure!(
            meta.len() <= TEMPLATE_FILE_LIMIT,
            "`{name}` is larger than 256 KiB"
        );
        let mut text = String::new();
        File::open(&path)
            .and_then(|mut file| file.read_to_string(&mut text))
            .with_context(|| format!("cannot read `{name}` as UTF-8 text"))?;
        Ok(text)
    };
    Some(read())
}

/// Fills in each combination of answers, and checks each different result
/// with Compose. The same problem counts once, for the first combination
/// that has it.
fn problems(name: &str, template: &Contents, envs: &[(String, String)]) -> Result<Vec<String>> {
    let (combinations, more) = template
        .metadata
        .questions
        .combinations(name, COMBINATIONS)?;
    if more {
        warn!(
            "template {name} has more than {COMBINATIONS} combinations of answers; checked only \
             the first {COMBINATIONS}"
        );
    }
    let mut seen = BTreeSet::new();
    let mut messages = BTreeSet::new();
    let mut problems = Vec::new();
    for answers in combinations {
        let Err(err) = check_result(name, template, &answers, envs, &mut seen) else {
            continue;
        };
        let message = format!("{err:#}");
        if messages.insert(message.clone()) {
            problems.push(if answers.is_empty() {
                message
            } else {
                format!("with {answers}: {message}")
            });
        }
    }
    Ok(problems)
}

/// Checks the file for `answers`, unless it is one of `seen`.
fn check_result(
    name: &str,
    template: &Contents,
    answers: &Answers,
    envs: &[(String, String)],
    seen: &mut BTreeSet<String>,
) -> Result<()> {
    let text = render::render(&template.compose, name, answers)?;
    // holo adds its own first lines, and their length depends on the host.
    let added = managed::repository_comments(answers)?.len();
    ensure!(
        u64::try_from(text.len() + added)
            .is_ok_and(|len| len + FIRST_LINE_LIMIT <= holo_sys::dir::FILE_LIMIT),
        "the file would be larger than 1 MiB"
    );
    if !seen.insert(text.clone()) {
        return Ok(());
    }
    ComposeFile::read(&text, envs)?.check_names(name)
}

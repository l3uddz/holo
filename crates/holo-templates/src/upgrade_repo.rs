//! The part of the template step of `holo update` for files from the
//! repositories in `template_repos`.

use std::collections::BTreeSet;
use std::path::Path;

use holo_config::Config;
use holo_docker_core::dotenv;
use holo_log::{detail, done, note};
use holo_release::{Client, Version};
use tracing::{error, warn};

use crate::community;
use crate::managed::{self, Inspected};
use crate::questions::Update;
use crate::repos::{RepoTemplate, Repos};
use crate::upgrade::{Mode, TemplateStatus, edited_by_hand, note_current};

/// A managed file from a repository, and what its header records.
pub(crate) struct RepoFile<'f> {
    /// `<stack>/<name>`.
    pub(crate) id: &'f str,
    /// The root of its stack.
    pub(crate) stack: &'f Path,
    /// Its service folder.
    pub(crate) dir: &'f Path,
    pub(crate) file: &'f Inspected,
    pub(crate) repo: &'f str,
    pub(crate) installed: Version,
}

/// Why a file keeps its text, as the status of its row. A step that stops
/// has already logged the reason.
type Step<T> = Result<T, TemplateStatus>;

/// The repositories that this run read, and the failures it already logged.
pub(crate) struct RepoUpdates<'a> {
    config: &'a Config,
    repos: Repos<'a>,
    mode: Mode,
    failed: BTreeSet<&'a str>,
}

impl<'a> RepoUpdates<'a> {
    pub(crate) fn new(config: &'a Config, client: &'a Client, mode: Mode) -> Self {
        Self {
            config,
            repos: Repos::new(config, client),
            mode,
            failed: BTreeSet::new(),
        }
    }

    /// Checks the file, and unless this is a check, rewrites it when a newer
    /// release changes the text that holo wrote.
    pub(crate) fn act(&mut self, service: &RepoFile<'_>) -> TemplateStatus {
        self.update(service).unwrap_or_else(|status| status)
    }

    fn update(&mut self, service: &RepoFile<'_>) -> Step<TemplateStatus> {
        let RepoFile { id, file, .. } = *service;
        let template = self.newer(service)?;
        let Some(stored) = file.answers() else {
            return Err(damaged(id, self.mode));
        };
        let answers = template
            .metadata
            .questions
            .update(&file.header.service, &stored)
            .map_err(|err| needs_answers(id, &template, &err, self.mode))?;
        let contents = managed::from_repository(&template, &file.header.service, &answers.answers)
            .map_err(|err| {
                warn!("template of {id}: cannot use the {template}: {err:#}; leaving it alone");
                TemplateStatus::Unknown
            })?;
        if file.was_written_as(&contents) {
            return Err(self.current(service));
        }
        if self.mode.check {
            return Ok(if file.edited {
                TemplateStatus::Edited
            } else {
                TemplateStatus::Update(template.version.to_string())
            });
        }
        if file.edited && !self.mode.force {
            edited_by_hand(id, service.dir);
            return Err(TemplateStatus::Edited);
        }
        managed::replace(file, &contents).map_err(|err| {
            error!("template of {id}: {err:#}");
            TemplateStatus::Failed
        })?;
        done!(
            "updated the {} template of {id} from {} to {}",
            template.name,
            service.installed,
            template.version
        );
        self.note_questions(service, &answers);
        Ok(TemplateStatus::Updated)
    }

    /// The template in the latest release, when that release is newer than
    /// the one in the header.
    fn newer(&mut self, service: &RepoFile<'_>) -> Step<RepoTemplate> {
        let (id, name) = (service.id, &service.file.header.template);
        let repo = self.repos.listed(service.repo).map_err(|err| {
            warn!("template of {id}: not updated, because {err:#}");
            TemplateStatus::NotListed
        })?;
        let was_limited = self.repos.rate_limited();
        let tag = match self.repos.tag(repo) {
            Ok(tag) => tag.to_owned(),
            Err(err) => return Err(self.fail(repo, &err, was_limited)),
        };
        let Some(latest) = Version::from_tag(&tag) else {
            warn!(
                "template of {id}: the latest release of {repo} has the tag `{tag}`, which is not \
                 vMAJOR.MINOR.PATCH; leaving it alone"
            );
            return Err(TemplateStatus::InvalidTag(tag));
        };
        if latest <= service.installed {
            return Err(self.current(service));
        }
        let was_limited = self.repos.rate_limited();
        let template = match self.repos.template(repo, name) {
            Ok(template) => template,
            Err(err) => return Err(self.fail(repo, &err, was_limited)),
        };
        match template {
            Some(Ok(template)) => Ok(template),
            Some(Err(err)) => {
                warn!(
                    "template of {id}: template `{name}` from {repo} {latest} is invalid: \
                     {err:#}; leaving it alone"
                );
                Err(TemplateStatus::Unknown)
            }
            None => {
                warn!(
                    "template of {id}: {repo} no longer has the template `{name}`; leaving it alone"
                );
                Err(TemplateStatus::Unknown)
            }
        }
    }

    /// Logs that holo cannot read `repo`, once for all its files. Suppresses
    /// duplicate logging when the error came from a cache-miss after another
    /// repository already hit GitHub's rate limit.
    fn fail(&mut self, repo: &'a str, err: &anyhow::Error, was_limited: bool) -> TemplateStatus {
        if !was_limited && self.failed.insert(repo) {
            error!("cannot read templates from {repo}: {err:#}");
        }
        TemplateStatus::Failed
    }

    fn current(&self, service: &RepoFile<'_>) -> TemplateStatus {
        note_current(
            self.mode,
            &format!(
                "template of {}: {} {} is up to date",
                service.id, service.file.header.template, service.installed
            ),
        );
        TemplateStatus::UpToDate
    }

    /// Logs the new questions that got their default, and the variables
    /// that the file needs and that are not set.
    fn note_questions(&self, service: &RepoFile<'_>, answers: &Update) {
        let id = service.id;
        if !answers.defaults.is_empty() {
            note!("new questions of {id}; `holo docker configure {id}` changes the answers:");
            for (name, answer) in &answers.defaults {
                detail!("{name}: using its default, {answer}");
            }
        }
        if answers.variables.is_empty() {
            return;
        }
        let env_file = dotenv::read(&service.stack.join(".env")).unwrap_or_default();
        for variable in &answers.variables {
            if !community::is_set(self.config, &env_file, variable) {
                note!("{id} needs {variable}: run `holo env set {variable}`");
            }
        }
    }
}

/// The user broke the answers line, so holo cannot render the file, also
/// with `--force`.
fn damaged(id: &str, mode: Mode) -> TemplateStatus {
    if !mode.check {
        error!(
            "template of {id}: cannot read the line `# holo-answers:` of its compose.yml; run \
             `holo docker configure --force {id}`, which asks the questions again"
        );
    }
    TemplateStatus::Edited
}

fn needs_answers(
    id: &str,
    template: &RepoTemplate,
    err: &anyhow::Error,
    mode: Mode,
) -> TemplateStatus {
    if !mode.check {
        error!(
            "template of {id}: {} {} needs an answer: {err:#}; run `holo docker configure {id}`",
            template.name, template.version
        );
    }
    TemplateStatus::NeedsAnswers
}

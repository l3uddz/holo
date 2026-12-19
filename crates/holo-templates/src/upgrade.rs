//! The template step of `holo update`: rewrites each managed `compose.yml` of
//! the registered stacks whose template this holo has in a newer version, or
//! whose repository has a newer release (see `upgrade_repo.rs`).

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use holo_config::Config;
use holo_docker_core::stack::{LOCAL_FILE, SERVICE_FILE, Service, Stack};
use holo_log::{done, note};
use holo_release::Client;
use tracing::{debug, error, warn};

use crate::managed::{self, Action, Inspected, Origin};
use crate::scaffold::Template;
use crate::upgrade_repo::{RepoFile, RepoUpdates};

/// What [`update_templates`] found and did.
#[derive(Debug, Default)]
pub struct TemplateReport {
    /// Every managed file, and every file that failed its check, in stack
    /// name order, then in deploy order.
    pub services: Vec<TemplateService>,
    /// Whether anything failed: a stack or a file that couldn't be read and,
    /// outside `--check`, an edited file that wasn't rewritten.
    pub failed: bool,
}

/// One managed file, or one that failed its check, or a stack whose
/// services couldn't be listed.
#[derive(Debug)]
pub struct TemplateService {
    /// `<stack>/<name>`, or `<stack>` for a stack that failed.
    pub id: String,
    /// The template and version its header records; `None` when it failed.
    pub current: Option<(String, String)>,
    /// What holo found or did.
    pub status: TemplateStatus,
}

/// What happened to a managed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateStatus {
    /// Its version is this holo's, or newer.
    UpToDate,
    /// `--check`: it would be rewritten at this version.
    Update(String),
    /// It was rewritten.
    Updated,
    /// It was edited by hand.
    Edited,
    /// Its template isn't one this holo has, or not a valid one of its
    /// repository's latest release.
    Unknown,
    /// Its repository isn't in `template_repos`.
    NotListed,
    /// The latest release of its repository has a tag that is no version.
    InvalidTag(String),
    /// The newer template has a question that only the user can answer.
    NeedsAnswers,
    /// It couldn't be checked or rewritten.
    Failed,
}

/// Checks the managed template files of every registered stack, and unless
/// `check`, rewrites those whose template is newer in this holo or in the
/// latest release of its repository, which `client` reads. `force` rewrites
/// edited files too. Runs no `docker` command.
#[must_use]
pub fn update_templates(
    config: &Config,
    client: &Client,
    check: bool,
    force: bool,
) -> TemplateReport {
    let mode = Mode { check, force };
    let mut repos = RepoUpdates::new(config, client, mode);
    let mut report = TemplateReport::default();
    for (name, path) in config.stacks() {
        match fs::metadata(path) {
            Ok(meta) if meta.is_dir() => {
                update_stack(name, path, mode, &mut repos, &mut report);
            }
            Err(err) if err.kind() != ErrorKind::NotFound => {
                error!(
                    "templates of stack `{name}`: cannot read {}: {err}",
                    path.display()
                );
                report.fail_stack(name);
            }
            _ => warn!(
                "registered stack `{name}` is missing: {}; skipping its templates",
                path.display()
            ),
        }
    }
    report
}

impl TemplateReport {
    fn fail_stack(&mut self, name: &str) {
        self.failed = true;
        self.services.push(TemplateService {
            id: name.to_owned(),
            current: None,
            status: TemplateStatus::Failed,
        });
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Mode {
    pub(crate) check: bool,
    pub(crate) force: bool,
}

fn update_stack(
    name: &str,
    path: &Path,
    mode: Mode,
    repos: &mut RepoUpdates<'_>,
    report: &mut TemplateReport,
) {
    let services = Stack::open(path).and_then(|stack| stack.services_strictly());
    let services = match services {
        Ok(services) => services,
        Err(err) => {
            error!("templates of stack `{name}`: {err:#}");
            report.fail_stack(name);
            return;
        }
    };
    let mut changed = false;
    for service in &services {
        let Some(row) = update_service(name, path, service, mode, repos) else {
            continue;
        };
        changed |= row.status == TemplateStatus::Updated;
        report.failed |= row.status == TemplateStatus::Failed
            || (!mode.check
                && matches!(
                    row.status,
                    TemplateStatus::Edited | TemplateStatus::NeedsAnswers
                ));
        report.services.push(row);
    }
    if changed {
        note!("run `holo docker up {name}` to deploy the updated templates");
    }
}

/// The row of one service, or `None` when its file isn't managed.
fn update_service(
    stack: &str,
    root: &Path,
    service: &Service,
    mode: Mode,
    repos: &mut RepoUpdates<'_>,
) -> Option<TemplateService> {
    let id = format!("{stack}/{}", service.id());
    let file = match managed::inspect(service.dir()) {
        Ok(file) => file?,
        Err(err) => {
            error!("template of {id}: {err:#}");
            return Some(TemplateService {
                id,
                current: None,
                status: TemplateStatus::Failed,
            });
        }
    };
    let status = match &file.header.origin {
        Origin::BuiltIn(_) => act(&id, service.dir(), &file, mode),
        Origin::Repository { repo, version } => repos.act(&RepoFile {
            id: &id,
            stack: root,
            dir: service.dir(),
            file: &file,
            repo,
            installed: *version,
        }),
    };
    let header = file.header;
    let version = header.version();
    Some(TemplateService {
        id,
        current: Some((header.template, version)),
        status,
    })
}

/// Logs that a file is up to date. With --check, the table on stdout
/// already says so, so it is only a debug line.
pub(crate) fn note_current(mode: Mode, message: &str) {
    if mode.check {
        debug!("{message}");
    } else {
        note!("{message}");
    }
}

/// Logs that the file in the service folder `dir` was edited, so holo
/// leaves it alone.
pub(crate) fn edited_by_hand(id: &str, dir: &Path) {
    error!(
        "template of {id}: {} was changed by hand; copy the changes you want to keep to {}, then \
         run `holo update --force`, which replaces every edited template file",
        dir.join(SERVICE_FILE).display(),
        dir.join(LOCAL_FILE).display(),
    );
}

fn act(id: &str, dir: &Path, file: &Inspected, mode: Mode) -> TemplateStatus {
    let (template, version) = (&file.header.template, file.header.version());
    match managed::plan(&file.header, file.edited) {
        Action::Current => {
            note_current(
                mode,
                &format!("template of {id}: {template} {version} is up to date"),
            );
            TemplateStatus::UpToDate
        }
        Action::Unknown => {
            warn!("template of {id}: this holo has no template `{template}`; leaving it alone");
            TemplateStatus::Unknown
        }
        Action::Update { to, .. } if mode.check => TemplateStatus::Update(to.to_string()),
        Action::Edited { .. } if mode.check => TemplateStatus::Edited,
        Action::Edited { .. } if !mode.force => {
            edited_by_hand(id, dir);
            TemplateStatus::Edited
        }
        Action::Update { template, to } | Action::Edited { template, to } => {
            rewrite(id, file, template, to)
        }
    }
}

fn rewrite(id: &str, file: &Inspected, template: Template, to: u32) -> TemplateStatus {
    let contents = match managed::managed(template, &file.header.service) {
        Ok(contents) => contents,
        Err(err) => {
            error!("template of {id}: {err:#}");
            return TemplateStatus::Failed;
        }
    };
    match managed::replace(file, &contents) {
        Ok(()) => {
            done!(
                "updated the {} template of {id} from {} to {to}",
                template.name(),
                file.header.version()
            );
            TemplateStatus::Updated
        }
        Err(err) => {
            error!("template of {id}: {err:#}");
            TemplateStatus::Failed
        }
    }
}

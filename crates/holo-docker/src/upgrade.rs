//! The template step of `holo update`: rewrites each managed `compose.yml` of
//! the registered stacks whose template this holo has in a newer version.

use std::path::Path;

use holo_config::Config;
use tracing::{error, info, warn};

use crate::managed::{self, Action, Inspected};
use crate::scaffold::Template;
use crate::stack::{LOCAL_FILE, SERVICE_FILE, Service, Stack};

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

/// One managed file, or one that failed its check.
#[derive(Debug)]
pub struct TemplateService {
    /// `<stack>:<group>/<name>`.
    pub id: String,
    /// The template and version its header records; `None` when it failed.
    pub current: Option<(String, u32)>,
    /// What holo found or did.
    pub status: TemplateStatus,
}

/// What happened to a managed file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateStatus {
    /// Its version is this holo's, or newer.
    UpToDate,
    /// `--check`: it would be rewritten at this version.
    Update(u32),
    /// It was rewritten at this version.
    Updated(u32),
    /// It was edited by hand, and this version exists.
    Edited(u32),
    /// Its template isn't one this holo has.
    Unknown,
    /// It couldn't be checked or rewritten.
    Failed,
}

/// Checks the managed template files of every registered stack, and unless
/// `check`, rewrites those whose template is newer in this holo. `force`
/// rewrites edited files too. Runs no `docker` command.
#[must_use]
pub fn update_templates(config: &Config, check: bool, force: bool) -> TemplateReport {
    let mut report = TemplateReport::default();
    for (name, path) in config.stacks() {
        if !path.is_dir() {
            warn!(
                "registered stack `{name}` is missing: {}; skipping its templates",
                path.display()
            );
            continue;
        }
        update_stack(name, path, Mode { check, force }, &mut report);
    }
    report
}

#[derive(Clone, Copy)]
struct Mode {
    check: bool,
    force: bool,
}

fn update_stack(name: &str, path: &Path, mode: Mode, report: &mut TemplateReport) {
    let services = Stack::locate(Some(path), path).and_then(|stack| stack.services());
    let services = match services {
        Ok(services) => services,
        Err(err) => {
            error!("templates of stack `{name}`: {err:#}");
            report.failed = true;
            return;
        }
    };
    let mut changed = false;
    for service in &services {
        let Some(row) = update_service(name, service, mode) else {
            continue;
        };
        changed |= matches!(row.status, TemplateStatus::Updated(_));
        report.failed |= row.status == TemplateStatus::Failed
            || (!mode.check && matches!(row.status, TemplateStatus::Edited(_)));
        report.services.push(row);
    }
    if changed {
        info!("run `holo docker up --stack {name}` to deploy the updated templates");
    }
}

/// The row of one service, or `None` when its file isn't managed.
fn update_service(stack: &str, service: &Service, mode: Mode) -> Option<TemplateService> {
    let id = format!("{stack}:{}", service.id());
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
    let status = act(&id, service.dir(), &file, mode);
    let header = file.header;
    Some(TemplateService {
        id,
        current: Some((header.template, header.version)),
        status,
    })
}

fn act(id: &str, dir: &Path, file: &Inspected, mode: Mode) -> TemplateStatus {
    let (template, version) = (&file.header.template, file.header.version);
    match managed::plan(file) {
        Action::Current => {
            info!("template of {id}: {template} {version} is up to date");
            TemplateStatus::UpToDate
        }
        Action::Unknown => {
            warn!("template of {id}: this holo has no template `{template}`; leaving it alone");
            TemplateStatus::Unknown
        }
        Action::Update { to, .. } | Action::Edited { to, .. } if mode.check => {
            if file.edited {
                TemplateStatus::Edited(to)
            } else {
                TemplateStatus::Update(to)
            }
        }
        Action::Edited { to, .. } if !mode.force => {
            error!(
                "template of {id}: {} was changed by hand; to keep the changes, move them to \
                 {} and run `holo update` again, or drop them with `holo update --force`",
                dir.join(SERVICE_FILE).display(),
                dir.join(LOCAL_FILE).display(),
            );
            TemplateStatus::Edited(to)
        }
        Action::Update { template, to } | Action::Edited { template, to } => {
            rewrite(id, dir, file, template, to)
        }
    }
}

fn rewrite(id: &str, dir: &Path, file: &Inspected, template: Template, to: u32) -> TemplateStatus {
    let contents = managed::managed(template, &file.header.service);
    match managed::replace(dir, file, &contents) {
        Ok(()) => {
            info!(
                "updated the {} template of {id} from {} to {to}",
                template.name(),
                file.header.version
            );
            TemplateStatus::Updated(to)
        }
        Err(err) => {
            error!("template of {id}: {err:#}");
            TemplateStatus::Failed
        }
    }
}

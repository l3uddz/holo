//! The template step of `holo update`: rewrites each managed `compose.yml` of
//! the registered stacks whose template this holo has in a newer version.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use holo_config::Config;
use holo_log::{done, note};
use tracing::{debug, error, warn};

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

/// One managed file, or one that failed its check, or a stack whose
/// services couldn't be listed.
#[derive(Debug)]
pub struct TemplateService {
    /// `<stack>/<name>`, or `<stack>` for a stack that failed.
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
        match fs::metadata(path) {
            Ok(meta) if meta.is_dir() => {
                update_stack(name, path, Mode { check, force }, &mut report);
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
struct Mode {
    check: bool,
    force: bool,
}

fn update_stack(name: &str, path: &Path, mode: Mode, report: &mut TemplateReport) {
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
        let Some(row) = update_service(name, service, mode) else {
            continue;
        };
        changed |= matches!(row.status, TemplateStatus::Updated(_));
        report.failed |= row.status == TemplateStatus::Failed
            || (!mode.check && matches!(row.status, TemplateStatus::Edited(_)));
        report.services.push(row);
    }
    if changed {
        note!("run `holo docker up {name}` to deploy the updated templates");
    }
}

/// The row of one service, or `None` when its file isn't managed.
fn update_service(stack: &str, service: &Service, mode: Mode) -> Option<TemplateService> {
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
    let status = act(&id, service.dir(), &file, mode);
    let header = file.header;
    Some(TemplateService {
        id,
        current: Some((header.template, header.version)),
        status,
    })
}

/// Logs that a file is up to date. With --check, the table on stdout
/// already says so, so it is only a debug line.
fn note_current(mode: Mode, message: &str) {
    if mode.check {
        debug!("{message}");
    } else {
        note!("{message}");
    }
}

fn act(id: &str, dir: &Path, file: &Inspected, mode: Mode) -> TemplateStatus {
    let (template, version) = (&file.header.template, file.header.version);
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
        Action::Update { to, .. } | Action::Edited { to, .. } if mode.check => {
            if file.edited {
                TemplateStatus::Edited(to)
            } else {
                TemplateStatus::Update(to)
            }
        }
        Action::Edited { to, .. } if !mode.force => {
            error!(
                "template of {id}: {} was changed by hand; copy the changes you want to keep to \
                 {}, then run `holo update --force`, which replaces every edited template file",
                dir.join(SERVICE_FILE).display(),
                dir.join(LOCAL_FILE).display(),
            );
            TemplateStatus::Edited(to)
        }
        Action::Update { template, to } | Action::Edited { template, to } => {
            rewrite(id, file, template, to)
        }
    }
}

fn rewrite(id: &str, file: &Inspected, template: Template, to: u32) -> TemplateStatus {
    let contents = managed::managed(template, &file.header.service);
    match managed::replace(file, &contents) {
        Ok(()) => {
            done!(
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

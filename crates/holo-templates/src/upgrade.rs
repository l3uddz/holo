//! The template step of `holo update`: rewrites each managed `compose.yml` of
//! the registered stacks whose template this holo has in a newer version, or
//! whose repository has a newer release (see `upgrade_repo.rs`).

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::Result;
use holo_config::Config;
use holo_docker_core::stack::{LOCAL_FILE, SERVICE_FILE, Service, Stack};
use holo_log::{done, note};
use holo_release::Client;
use tracing::{debug, error, warn};

use crate::managed::{self, Action, Inspected, Origin};
use crate::questions::Answers;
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
    let contents =
        match render_builtin_upgrade(id, file, template, to, template.first_answers_version()) {
            Ok(Some(contents)) => contents,
            Ok(None) => return TemplateStatus::Failed,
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

/// Renders the replacement contents for a built-in template upgrade from the
/// file's recorded version to `target_version`. Returns `Ok(None)` when an
/// answer-bearing version has a damaged `# holo-answers:` line (after logging
/// an error pointing to `holo docker configure --force`).
fn render_builtin_upgrade(
    id: &str,
    file: &Inspected,
    template: Template,
    target_version: u32,
    first_answers_version: Option<u32>,
) -> Result<Option<String>> {
    let Origin::BuiltIn(installed) = file.header.origin else {
        return Ok(None);
    };
    let service = &file.header.service;
    let Some(first) = first_answers_version else {
        return managed::managed_with_version(
            template,
            target_version,
            service,
            &Answers::default(),
        )
        .map(Some);
    };
    let stored = if installed < first {
        BTreeMap::new()
    } else if let Some(answers) = file.answers() {
        answers
    } else {
        error!(
            "template of {id}: cannot read the line `# holo-answers:` of its compose.yml; run \
             `holo docker configure --force {id}`, which asks the questions again"
        );
        return Ok(None);
    };
    let answers = template.questions()?.update(service, &stored)?;
    managed::managed_with_version(template, target_version, service, &answers.answers).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_inspected(contents: &str) -> (tempfile::TempDir, Inspected) {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(SERVICE_FILE), contents).unwrap();
        let file = managed::inspect(tmp.path()).unwrap().unwrap();
        (tmp, file)
    }

    #[test]
    fn migrates_pre_answer_caddy_v7_to_v8_with_http3_false() {
        let body = "# caddy v7 body without answers\nservices: {}\n";
        let v7 = format!(
            "# holo-template: template=caddy version=7 service=caddy sha256={}\n{body}",
            managed::sha256(body.as_bytes())
        );
        let (_tmp, file) = write_inspected(&v7);
        assert!(!file.edited);
        let updated = render_builtin_upgrade("infra/caddy", &file, Template::Caddy, 8, Some(8))
            .unwrap()
            .unwrap();
        assert!(updated.starts_with("# holo-template: template=caddy version=8 service=caddy "));
        assert_eq!(
            updated.lines().nth(2),
            Some(r#"# holo-answers: {"http3":false}"#)
        );
        assert!(!updated.contains("protocol: \"udp\""));
        assert!(updated.contains("holo.caddy.servers.protocols: \"h1 h2\""));
    }

    #[test]
    fn preserves_stored_http3_true_across_future_caddy_versions() {
        let answers = Template::Caddy
            .questions()
            .unwrap()
            .resolve_answers("caddy", None, &["http3=true".to_owned()])
            .unwrap();
        let v8 = managed::managed_with_version(Template::Caddy, 8, "caddy", &answers).unwrap();
        let (_tmp, file) = write_inspected(&v8);
        assert!(!file.edited);

        let v9 = render_builtin_upgrade("infra/caddy", &file, Template::Caddy, 9, Some(8))
            .unwrap()
            .unwrap();
        assert!(v9.starts_with("# holo-template: template=caddy version=9 service=caddy "));
        assert_eq!(v9.lines().nth(2), Some(r#"# holo-answers: {"http3":true}"#));
        assert!(v9.contains("protocol: \"udp\""));
        assert!(!v9.contains("holo.caddy.servers.protocols"));
        assert!(v9.contains("net.ipv4.tcp_slow_start_after_idle: \"0\""));
        assert!(v9.contains("net.ipv4.tcp_mtu_probing: \"1\""));
        assert!(v9.contains("net.ipv4.tcp_notsent_lowat: \"131072\""));
    }

    #[test]
    fn fails_upgrade_when_answer_bearing_caddy_file_has_damaged_answers() {
        let body = "# line 2\n# holo-answers: not-json\nservices: {}\n";
        let damaged_v8 = format!(
            "# holo-template: template=caddy version=8 service=caddy sha256={}\n{body}",
            managed::sha256(body.as_bytes())
        );
        let (_tmp, file) = write_inspected(&damaged_v8);
        assert!(!file.edited);
        let result =
            render_builtin_upgrade("infra/caddy", &file, Template::Caddy, 9, Some(8)).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn update_templates_skips_file_stack_and_fails_on_unreadable_stack_path() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();

        let file_stack = tmp.path().join("file-stack");
        fs::create_dir(&file_stack).unwrap();
        config.add_stack("file-stack", &file_stack).unwrap();
        fs::remove_dir(&file_stack).unwrap();
        fs::write(&file_stack, "").unwrap();

        let broken_parent = tmp.path().join("broken-parent");
        let broken_stack = broken_parent.join("stack");
        fs::create_dir_all(&broken_stack).unwrap();
        config.add_stack("broken", &broken_stack).unwrap();
        fs::remove_dir_all(&broken_parent).unwrap();
        fs::write(&broken_parent, "").unwrap();

        let client = Client::new(&config, "test").unwrap();
        let report = update_templates(&config, &client, true, false);
        assert!(report.failed);
        assert_eq!(report.services.len(), 1);
        assert_eq!(report.services[0].id, "broken");
        assert_eq!(report.services[0].status, TemplateStatus::Failed);
    }

    #[test]
    fn check_mode_with_force_reports_edited_template_without_rewriting_file() {
        let body = "# edited caddy v8\nservices: {}\n";
        let edited_v8 = format!(
            "# holo-template: template=caddy version=8 service=caddy sha256={}\n{body}# hand edit\n",
            managed::sha256(body.as_bytes())
        );
        let (tmp, file) = write_inspected(&edited_v8);
        assert!(file.edited);

        let status = act(
            "infra/caddy",
            tmp.path(),
            &file,
            Mode {
                check: true,
                force: true,
            },
        );
        assert_eq!(status, TemplateStatus::Edited);
        assert_eq!(
            fs::read_to_string(tmp.path().join(SERVICE_FILE)).unwrap(),
            edited_v8
        );
    }
}

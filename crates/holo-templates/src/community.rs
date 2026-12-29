//! Services from the templates of the repositories in `template_repos`:
//! `holo docker new --template` for a template that is not built in, and
//! `holo docker configure`.

use std::collections::{BTreeMap, HashMap};

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::Config;
use holo_docker_core::address::{self, Address};
use holo_docker_core::dotenv;
use holo_docker_core::stack::{LOCAL_FILE, SERVICE_FILE, Stack};
use holo_docker_core::target::registered_stack;
use holo_log::{detail, done, note};
use holo_release::Client;
use tracing::warn;

use crate::infra::{self, Names};
use crate::managed::{self, Inspected, Origin};
use crate::questions::Answer;
use crate::repos::{RepoTemplate, Repos};
use crate::scaffold::{self, Template, check_new_name};
use crate::template_check::ComposeFile;

/// Creates the service at `target` from the template `name` of `repo`, or
/// of the first repository that has it. Every check that needs no template
/// comes before the first request, and holo stores and writes nothing
/// before the last check.
///
/// # Errors
///
/// Fails if the target address, template, answers, Compose validation,
/// secret storage, or file creation fails.
pub fn create(
    config: &mut Config,
    target: &str,
    repo: Option<&str>,
    name: &str,
    set: &[String],
) -> Result<()> {
    let address = Address::parse(target)?;
    let client = Client::new(config, env!("CARGO_PKG_VERSION"))?;
    let mut repos = Repos::new(config, &client);
    if let Some(repo) = repo {
        repos.listed(repo)?;
    }
    let stack_name = app_stack(config, &address)?;
    let service = address.name;
    check_new_name(config, &stack_name, service, None)?;
    let root = config
        .stacks()
        .get(&stack_name)
        .context("the stack is not registered")?;
    let stack = Stack::open_registered(&stack_name, root)?;
    scaffold::check_free(&stack, service)?;
    let names = Names::read(&stack, config, None)?;
    names.check_service(&stack_name, service)?;

    let template = repos.find(repo, name)?;
    let draft = Draft::new(config, &stack, &template, service, set, &BTreeMap::new())?;
    draft.check_helpers(&names, &stack_name, &template, service)?;
    draft.store_variables(config)?;
    let path = scaffold::write(&stack, service, &draft.contents)?;
    done!(
        "created {} from the template {} of {} {}; review it, then run `holo docker up \
         {stack_name}`",
        path.display(),
        template.name,
        template.repo,
        template.version
    );
    draft.note_access();
    note!("the comments at the top of the file hold the next steps");
    Ok(())
}

/// Asks the questions of the service at `address` again, with the latest
/// release of its repository template or with its built-in template, and
/// rewrites its file. `force` also replaces a file that was edited by hand.
///
/// # Errors
///
/// Fails if the service is not found or has no questions, was hand-edited
/// without `force`, fails template/Compose checks, or cannot be rewritten.
pub fn configure(config: &mut Config, address: &str, set: &[String], force: bool) -> Result<()> {
    let found = address::find(config, &Address::parse(address)?)?;
    let id = found.id();
    let Some(file) = managed::inspect(found.service.dir())? else {
        bail!(
            "{id} does not come from a template, so it has no questions; change it with `holo \
             docker override {id}`"
        );
    };
    match &file.header.origin {
        Origin::BuiltIn(installed) => configure_builtin(&found, &file, *installed, set, force),
        Origin::Repository { repo, version } => {
            configure_repository(config, &found, &file, repo, *version, set, force)
        }
    }
}

fn configure_builtin(
    found: &address::Found,
    file: &Inspected,
    installed: u32,
    set: &[String],
    force: bool,
) -> Result<()> {
    let id = found.id();
    let Some(template) = Template::from_name(&file.header.template) else {
        bail!(
            "this holo has no built-in template `{}`; update holo first",
            file.header.template
        );
    };
    let questions = template.questions()?;
    ensure!(
        !questions.is_empty(),
        "the built-in template {} has no questions; change {id} with `holo docker override {id}`",
        template.name()
    );
    ensure!(
        template.version() >= installed,
        "{id} comes from built-in template {} version {installed}, which is newer than this \
         holo's version {}",
        template.name(),
        template.version()
    );
    ensure_not_edited(&id, found, file, force)?;
    let stored = builtin_stored_answers(&id, file, template, installed);
    let service = &file.header.service;
    let responses = questions.ask_stdio(service, set, &stored, |_| false)?;
    let contents = managed::managed_with_answers(template, service, &responses.answers)?;
    if !file.edited && installed == template.version() && file.has_body_of(&contents) {
        note!("nothing changed in {id}");
        return Ok(());
    }
    managed::replace(file, &contents)?;
    done!(
        "configured {id} with the built-in template {} {}; review it, then run `holo docker up {}`",
        template.name(),
        template.version(),
        found.stack_name
    );
    Ok(())
}

fn builtin_stored_answers(
    id: &str,
    file: &Inspected,
    template: Template,
    installed: u32,
) -> BTreeMap<String, Answer> {
    if template
        .first_answers_version()
        .is_some_and(|first| installed < first)
    {
        return BTreeMap::new();
    }
    file.answers().unwrap_or_else(|| {
        warn!("cannot read the old answers of {id}, so the questions start from their defaults");
        BTreeMap::new()
    })
}

fn configure_repository(
    config: &mut Config,
    found: &address::Found,
    file: &Inspected,
    repo: &str,
    installed: holo_release::Version,
    set: &[String],
    force: bool,
) -> Result<()> {
    let id = found.id();
    ensure_not_edited(&id, found, file, force)?;
    let client = Client::new(config, env!("CARGO_PKG_VERSION"))?;
    let mut repos = Repos::new(config, &client);
    repos.listed(repo)?;
    let names = Names::read(&found.stack, config, Some(found.service.name()))?;

    let template = repos.find(Some(repo), &file.header.template)?;
    ensure!(
        template.version >= installed,
        "{id} comes from {repo} {installed}, but its latest release is {}, which is older",
        template.version
    );
    ensure!(
        !template.metadata.questions.is_empty(),
        "the {template} has no questions; change {id} with `holo docker override {id}`"
    );
    let stored = file.answers().unwrap_or_else(|| {
        warn!("cannot read the old answers of {id}, so the questions start from their defaults");
        BTreeMap::new()
    });
    let service = &file.header.service;
    let draft = Draft::new(config, &found.stack, &template, service, set, &stored)?;
    names.check_folder(&found.stack_name, service)?;
    names.check_service(&found.stack_name, service)?;
    draft.check_helpers(&names, &found.stack_name, &template, service)?;
    draft.store_variables(config)?;
    if !file.edited && file.has_body_of(&draft.contents) {
        note!("nothing changed in {id}");
        return Ok(());
    }
    managed::replace(file, &draft.contents)?;
    done!(
        "configured {id} with the template {} of {} {}; review it, then run `holo docker up {}`",
        template.name,
        template.repo,
        template.version,
        found.stack_name
    );
    draft.note_access();
    Ok(())
}

fn ensure_not_edited(
    id: &str,
    found: &address::Found,
    file: &Inspected,
    force: bool,
) -> Result<()> {
    ensure!(
        force || !file.edited,
        "{} was changed by hand; copy the changes you want to keep to {}, then run `holo docker \
         configure --force {id}`, which replaces the file",
        found.service.dir().join(SERVICE_FILE).display(),
        found.service.dir().join(LOCAL_FILE).display(),
    );
    Ok(())
}

/// The stack for a service from a repository template, which is never
/// `infra`.
fn app_stack(config: &Config, address: &Address<'_>) -> Result<String> {
    ensure!(
        address.stack != Some(infra::NAME),
        "the infra stack holds only holo's built-in templates; a template from a repository needs \
         a stack for apps: `holo docker new <stack>/{}`",
        address.name
    );
    registered_stack(config, address, "")
}

/// A managed file that passed every check of its own, and the variables to
/// store before holo writes it.
struct Draft {
    contents: String,
    compose: ComposeFile,
    variables: BTreeMap<String, String>,
}

impl Draft {
    /// Asks the questions of `template`, with the `stored` answers as
    /// defaults, and reads the result with Compose.
    fn new(
        config: &Config,
        stack: &Stack,
        template: &RepoTemplate,
        service: &str,
        set: &[String],
        stored: &BTreeMap<String, Answer>,
    ) -> Result<Self> {
        let env_file = dotenv::read(&stack.root().join(".env"))?;
        let responses =
            template
                .metadata
                .questions
                .ask_stdio(service, set, stored, |variable| {
                    is_set(config, &env_file, variable)
                })?;
        let contents = managed::from_repository(template, service, &responses.answers)
            .with_context(|| format!("cannot use the {template}"))?;
        let compose = ComposeFile::read(&contents, &config.preference_exports())
            .with_context(|| format!("Compose refuses the {template}"))?;
        compose
            .check_names(service)
            .and_then(|()| compose.check_labels())
            .with_context(|| format!("cannot use the {template}"))?;
        Ok(Self {
            contents,
            compose,
            variables: responses.variables,
        })
    }

    fn check_helpers(
        &self,
        names: &Names,
        stack_name: &str,
        template: &RepoTemplate,
        service: &str,
    ) -> Result<()> {
        self.compose
            .names()
            .filter(|name| *name != service)
            .try_for_each(|helper| names.check_helper(stack_name, &template.name, helper))
    }

    /// Stores the answers to the `variable` questions, as `holo env` does.
    fn store_variables(&self, config: &mut Config) -> Result<()> {
        if self.variables.is_empty() {
            return Ok(());
        }
        let variables: Vec<_> = self
            .variables
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        config.set_variables(&variables)?;
        let names: Vec<_> = self.variables.keys().map(String::as_str).collect();
        done!("stored {} with `holo env`", names.join(", "));
        Ok(())
    }

    fn note_access(&self) {
        let access = self.compose.access();
        if access.is_empty() {
            return;
        }
        note!("the template asks for this access:");
        for line in access {
            detail!("{line}");
        }
    }
}

/// Whether Compose gets a value for `variable` from holo's environment,
/// `holo env` or the stack's `.env`. An empty one in the environment hides
/// the `.env`, as it does for Compose.
pub(crate) fn is_set(config: &Config, env_file: &HashMap<String, String>, variable: &str) -> bool {
    if let Some((value, _)) = config.variable(variable) {
        return !value.is_empty();
    }
    std::env::var_os(variable).map_or_else(
        || {
            env_file
                .get(variable)
                .is_some_and(|value| !value.is_empty())
        },
        |value| !value.is_empty(),
    )
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{self, Write};
    use std::sync::{Arc, Mutex};

    use super::*;

    struct LogBuffer(Arc<Mutex<Vec<u8>>>);

    impl Write for LogBuffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn builtin_stored_answers_skips_pre_answer_versions_without_warning_and_reads_newer() {
        let tmp = tempfile::tempdir().unwrap();
        let body = "# caddy v7 body\nservices: {}\n";
        let v7 = format!(
            "# holo-template: template=caddy version=7 service=caddy sha256={}\n{body}",
            managed::sha256(body.as_bytes())
        );
        fs::write(tmp.path().join(SERVICE_FILE), &v7).unwrap();
        let v7_file = managed::inspect(tmp.path()).unwrap().unwrap();

        let logs = Arc::new(Mutex::new(Vec::new()));
        let writer = Arc::clone(&logs);
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(move || LogBuffer(Arc::clone(&writer)))
            .finish();
        let pre = tracing::subscriber::with_default(subscriber, || {
            builtin_stored_answers("infra/caddy", &v7_file, Template::Caddy, 7)
        });
        assert!(pre.is_empty());
        let logged = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
        assert!(!logged.contains("cannot read the old answers"), "{logged}");

        let answers = Template::Caddy
            .questions()
            .unwrap()
            .resolve_answers("caddy", None, &["http3=true".to_owned()])
            .unwrap();
        let v8 = managed::managed_with_version(Template::Caddy, 8, "caddy", &answers).unwrap();
        fs::write(tmp.path().join(SERVICE_FILE), &v8).unwrap();
        let v8_file = managed::inspect(tmp.path()).unwrap().unwrap();
        assert_eq!(
            builtin_stored_answers("infra/caddy", &v8_file, Template::Caddy, 8).get("http3"),
            Some(&Answer::Bool(true))
        );
    }
}

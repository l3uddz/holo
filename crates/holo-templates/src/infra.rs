//! The infra stack: the registered stack `infra`, which holds the services
//! of the infra templates, the host-wide controllers that run once per host
//! and serve every stack.

use std::collections::BTreeSet;

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::Config;
use holo_docker_core::address::Address;
use holo_docker_core::registry;
use holo_docker_core::stack::{INFRA_STACK, Service, Stack};
use holo_log::done;
use tracing::{debug, warn};

use crate::managed::{self, Inspected, Origin};
use crate::scaffold::Template;
use crate::template_check::ComposeFile;

/// The fixed name of the infra stack.
pub const NAME: &str = INFRA_STACK;

/// The stack that `holo docker new <address> --template <template>` uses for
/// an infra template: always `infra`, so an address may name no other stack.
///
/// # Errors
///
/// Fails if `address` explicitly names a stack other than `infra`.
pub fn target(address: &Address<'_>, template: Template) -> Result<&'static str> {
    match address.stack {
        None | Some(NAME) => Ok(NAME),
        Some(_) => bail!(
            "the {t} template runs once per host in the infra stack; leave out the stack: \
             `holo docker new {name} --template {t}`",
            t = template.name(),
            name = address.name
        ),
    }
}

/// The template that `service` comes from: the known template that the
/// header of its `compose.yml` names, also when the body was edited. A
/// file without the header, with an unknown template, or that holo cannot
/// inspect, such as a broken header, counts as none, with a debug line.
fn template_of(service: &Service) -> Option<Template> {
    let (template, _) = inspect(service)?.header.built_in()?;
    Some(template)
}

/// The managed file of `service`, or `None` when it has none that holo can
/// inspect.
fn inspect(service: &Service) -> Option<Inspected> {
    managed::inspect(service.dir()).unwrap_or_else(|err| {
        debug!("not reading the template of {}: {err:#}", service.name());
        None
    })
}

/// A Compose service name that a template service defines, with the folder
/// of that service and its template.
struct Defined {
    name: String,
    owner: String,
    template: String,
}

/// The Compose service names of a stack that holo knows: each folder, and
/// the names that the file of a template service defines.
#[derive(Default)]
pub struct Names {
    defined: Vec<Defined>,
    folders: Vec<String>,
}

impl Names {
    /// Reads the names of `stack`, except those of the service folder
    /// `skip`. It reads each file from a repository template with Compose,
    /// and warns about one that Compose refuses.
    ///
    /// # Errors
    ///
    /// Fails if the stack's services cannot be listed.
    pub fn read(stack: &Stack, config: &Config, skip: Option<&str>) -> Result<Self> {
        let mut names = Self::default();
        for service in stack.services()? {
            if skip == Some(service.name()) {
                continue;
            }
            if let Some(file) = inspect(&service) {
                names.add_file(service.name(), &file, config);
            }
            names.folders.push(service.name().to_owned());
        }
        Ok(names)
    }

    fn add_file(&mut self, owner: &str, file: &Inspected, config: &Config) {
        let defined = if let Some((template, _)) = file.header.built_in() {
            built_in_names(template, owner, &file.header.service)
        } else if matches!(file.header.origin, Origin::Repository { .. }) {
            let Ok(compose) = ComposeFile::read(&file.text(), &config.preference_exports()) else {
                // The user can have edited the file, so the message of
                // Compose could quote a value of theirs.
                warn!(
                    "did not check the Compose service names of `{owner}`, because Compose cannot \
                     read its compose.yml"
                );
                return;
            };
            compose.names().map(str::to_owned).collect()
        } else {
            return;
        };
        self.defined.extend(
            defined
                .into_iter()
                // The folder covers this one.
                .filter(|name| name != owner)
                .map(|name| Defined {
                    name,
                    owner: owner.to_owned(),
                    template: file.header.template.clone(),
                }),
        );
    }

    /// Refuses the new service `name` of the stack registered as
    /// `stack_name` when a template service of that stack defines a Compose
    /// service of that name. Compose would merge the two definitions
    /// without a word.
    ///
    /// # Errors
    ///
    /// Returns an error if a template service in the stack already defines
    /// `name`.
    pub fn check_service(&self, stack_name: &str, name: &str) -> Result<()> {
        if let Some(Defined {
            owner, template, ..
        }) = self.defined.iter().find(|defined| defined.name == name)
        {
            bail!(
                "service name {name} is taken in the stack {stack_name}: the {template} service \
                 {owner} defines a Compose service of that name; choose another name"
            );
        }
        Ok(())
    }

    /// Refuses the recorded service `name` of a file when another folder of
    /// the stack has that name, which a rename by hand can cause.
    pub(crate) fn check_folder(&self, stack_name: &str, name: &str) -> Result<()> {
        ensure!(
            !self.folders.iter().any(|folder| folder == name),
            "service name {name} is taken in the stack {stack_name}: another service folder has \
             that name; rename that folder, or create this service again under a new name"
        );
        Ok(())
    }

    /// Refuses a `helper` that the template called `template` defines when
    /// the stack registered as `stack_name` already uses that name.
    ///
    /// # Errors
    ///
    /// Returns an error if `helper` clashes with a service folder or a
    /// template-defined Compose service in the stack.
    pub fn check_helper(&self, stack_name: &str, template: &str, helper: &str) -> Result<()> {
        ensure!(
            !self.folders.iter().any(|folder| folder == helper)
                && !self.defined.iter().any(|defined| defined.name == helper),
            "the {template} template defines the Compose service {helper}, which the stack \
             {stack_name} already uses; choose another name for the template service"
        );
        Ok(())
    }
}

/// The names that a service from the built-in `template` defines. They
/// follow both the folder `owner` and the name that the header records,
/// which differ after a rename by hand.
fn built_in_names(template: Template, owner: &str, recorded: &str) -> Vec<String> {
    let bases = BTreeSet::from([owner, recorded]);
    bases
        .into_iter()
        .flat_map(|base| {
            let helpers = template.helpers().iter();
            std::iter::once(base.to_owned())
                .chain(helpers.map(move |suffix| format!("{base}{suffix}")))
        })
        .collect()
}

/// The Compose service names that the files of `stack` from built-in
/// templates define: each template service and its helpers. Runs no
/// `docker` command.
///
/// # Errors
///
/// Fails if the stack's services cannot be listed.
pub fn managed_names(stack: &Stack) -> Result<BTreeSet<String>> {
    Ok(stack
        .services()?
        .iter()
        .filter_map(|service| {
            let header = inspect(service)?.header;
            let (template, _) = header.built_in()?;
            Some(built_in_names(template, service.name(), &header.service))
        })
        .flatten()
        .collect())
}

/// The id `<stack>/<name>` of the first service of any registered stack,
/// enabled or disabled, that comes from `template`. Enabling a disabled
/// copy would run a second one. A stack that holo cannot read is skipped.
pub(crate) fn existing(config: &Config, template: Template) -> Option<String> {
    config.stacks().iter().find_map(|(stack_name, path)| {
        let services = Stack::open(path).and_then(|stack| stack.services());
        match services {
            Ok(services) => services
                .iter()
                .find(|service| template_of(service) == Some(template))
                .map(|service| format!("{stack_name}/{}", service.name())),
            Err(err) => {
                debug!("not checking the templates of stack {stack_name}: {err:#}");
                None
            }
        }
    })
}

/// Refuses a second service of `template` on this host.
///
/// # Errors
///
/// Returns an error if another registered stack already has a service created
/// from `template`.
pub fn check_unique(config: &Config, template: Template) -> Result<()> {
    if let Some(id) = existing(config, template) {
        bail!(
            "this host already has a {t} service: {id}; a host runs one",
            t = template.name()
        );
    }
    Ok(())
}

/// The enabled services of `stack` that come from an infra template, with
/// that template. A disabled one does not count, because `up` does not
/// deploy it.
fn misplaced(stack: &Stack) -> Result<Vec<(Service, Template)>> {
    Ok(stack
        .services()?
        .into_iter()
        .filter(Service::is_enabled)
        .filter_map(|service| {
            let template = template_of(&service).filter(|template| template.is_infra())?;
            Some((service, template))
        })
        .collect())
}

/// Refuses the stack `stack`, registered as `name`, when it is not `infra`
/// and holds an enabled service from an infra template. The error names
/// each one and how to move it.
///
/// # Errors
///
/// Fails if the stack cannot be read or contains a misplaced infra service.
pub fn check(name: &str, stack: &Stack) -> Result<()> {
    match misplaced_message(name, stack)? {
        Some(message) => bail!(message),
        None => Ok(()),
    }
}

/// What [`check`] refuses, as a message, or `None` when the stack may
/// deploy. Fails only when the stack's services cannot be read.
///
/// # Errors
///
/// Fails if the stack's services cannot be listed.
pub fn misplaced_message(name: &str, stack: &Stack) -> Result<Option<String>> {
    if name == NAME {
        return Ok(None);
    }
    let found = misplaced(stack)?;
    if found.is_empty() {
        return Ok(None);
    }
    let ids: Vec<String> = found
        .iter()
        .map(|(service, template)| {
            format!(
                "{name}/{} from the {} template",
                service.name(),
                template.name()
            )
        })
        .collect();
    let dirs: Vec<String> = found
        .iter()
        .map(|(service, _)| service.dir().display().to_string())
        .collect();
    let (runs, it) = if found.len() == 1 {
        ("runs", "it")
    } else {
        ("run", "them")
    };
    Ok(Some(format!(
        "{} {runs} only in the infra stack; to move {it}, run `holo docker down {name}`, run \
         `holo stack new infra` unless infra is registered, move {} into the infra stack's \
         folder, then run `holo docker up`",
        ids.join(" and "),
        dirs.join(" and ")
    )))
}

/// The registered infra stack. When `infra` is not registered, creates
/// `<stacks_dir>/infra` as `holo stack new infra` does and registers it.
///
/// # Errors
///
/// Fails if opening or creating the `infra` stack fails.
pub fn ensure(config: &mut Config) -> Result<Stack> {
    if let Some(path) = config.stacks().get(NAME) {
        return Stack::open(path).with_context(|| format!("registered stack `{NAME}`"));
    }
    let path = registry::create(config, NAME)?;
    done!(
        "created and registered stack `{NAME}` at {} for the host-wide services",
        path.display()
    );
    Stack::open(&path)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use tempfile::TempDir;

    use super::*;
    use crate::scaffold::{self, Source};

    /// A config that registers the stacks `names`, folders in `tmp`.
    fn config_with(tmp: &TempDir, names: &[&str]) -> Config {
        let mut config = Config::load_from(tmp.path().join("c.toml"), |_| None).unwrap();
        for name in names {
            let root = tmp.path().join(name);
            fs::create_dir_all(&root).unwrap();
            config.add_stack(name, &root).unwrap();
        }
        config
    }

    fn from_template(tmp: &TempDir, stack: &str, name: &str, template: Template) -> PathBuf {
        let stack = Stack::open(&tmp.path().join(stack)).unwrap();
        scaffold::create(&stack, name, Source::Template(template)).unwrap()
    }

    fn write(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    #[test]
    fn finds_a_service_of_the_template_in_any_stack() {
        let tmp = TempDir::new().unwrap();
        let config = config_with(&tmp, &["base", "media"]);
        assert_eq!(existing(&config, Template::Dockflare), None);
        let path = from_template(&tmp, "media", "tunnel", Template::Dockflare);
        assert_eq!(
            existing(&config, Template::Dockflare).as_deref(),
            Some("media/tunnel")
        );
        assert_eq!(existing(&config, Template::Caddy), None);
        // An edited body still comes from the template, and so does a
        // disabled service.
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, format!("{text}# mine\n")).unwrap();
        fs::write(path.parent().unwrap().join(".disabled"), "").unwrap();
        assert!(existing(&config, Template::Dockflare).is_some());
        let err = check_unique(&config, Template::Dockflare).unwrap_err();
        assert_eq!(
            err.to_string(),
            "this host already has a dockflare service: media/tunnel; a host runs one"
        );
    }

    #[test]
    fn refuses_an_enabled_infra_template_service_outside_infra() {
        let tmp = TempDir::new().unwrap();
        config_with(&tmp, &["base", "infra"]);
        let base = Stack::open(&tmp.path().join("base")).unwrap();
        assert!(check("base", &base).is_ok());
        let path = from_template(&tmp, "base", "dockflare", Template::Dockflare);
        let err = check("base", &base).unwrap_err().to_string();
        assert!(
            err.starts_with(
                "base/dockflare from the dockflare template runs only in the infra stack; to move \
                 it, run `holo docker down base`"
            ),
            "{err}"
        );
        assert!(
            err.contains(&path.parent().unwrap().display().to_string()),
            "{err}"
        );
        // Registered as `infra`, the same stack passes.
        assert!(check("infra", &base).is_ok());
        // A disabled one is not deployed.
        fs::write(path.parent().unwrap().join(".disabled"), "").unwrap();
        assert!(check("base", &base).is_ok());
    }

    #[test]
    fn other_files_come_from_no_template() {
        let tmp = TempDir::new().unwrap();
        let config = config_with(&tmp, &["media", "gone"]);
        fs::remove_dir(tmp.path().join("gone")).unwrap();
        let root = tmp.path().join("media");
        write(&root.join("plain/compose.yml"), "services: {}\n");
        write(
            &root.join("other/compose.yml"),
            "# holo-template: template=traefik version=1 service=other sha256=00\nservices: {}\n",
        );
        write(
            &root.join("broken/compose.yml"),
            "# holo-template: template=dockflare\nservices: {}\n",
        );
        assert_eq!(existing(&config, Template::Dockflare), None);
        assert!(check_unique(&config, Template::Dockflare).is_ok());
    }

    fn target_of(text: &str) -> Result<&'static str> {
        target(&Address::parse(text).unwrap(), Template::Caddy)
    }

    #[test]
    fn an_infra_template_goes_only_to_infra() {
        assert_eq!(target_of("caddy").unwrap(), "infra");
        assert_eq!(target_of("infra/caddy").unwrap(), "infra");
        let err = target_of("media/caddy").unwrap_err().to_string();
        assert!(
            err.contains("leave out the stack: `holo docker new caddy --template caddy`"),
            "{err}"
        );
    }

    #[test]
    fn managed_names_lists_built_in_services_and_helpers_for_folder_and_recorded_names() {
        let tmp = TempDir::new().unwrap();
        config_with(&tmp, &["infra"]);
        let infra = Stack::open(&tmp.path().join("infra")).unwrap();
        assert!(managed_names(&infra).unwrap().is_empty());

        write(&infra.root().join("plain/compose.yml"), "services: {}\n");
        from_template(&tmp, "infra", "dockflare", Template::Dockflare);
        let caddy_path = from_template(&tmp, "infra", "caddy", Template::Caddy);
        fs::rename(caddy_path.parent().unwrap(), infra.root().join("edge")).unwrap();

        let expected = BTreeSet::from([
            "caddy".to_owned(),
            "caddy-socket-proxy".to_owned(),
            "dockflare".to_owned(),
            "dockflare-cloudflared".to_owned(),
            "dockflare-redis".to_owned(),
            "dockflare-socket-proxy".to_owned(),
            "edge".to_owned(),
            "edge-socket-proxy".to_owned(),
        ]);
        assert_eq!(managed_names(&infra).unwrap(), expected);
    }
}

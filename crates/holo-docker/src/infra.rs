//! The infra stack: the registered stack `infra`, which holds the services
//! of the infra templates, the host-wide controllers that run once per host
//! and serve every stack.

use std::collections::BTreeSet;

use anyhow::{Context as _, Result, bail};
use holo_config::Config;
use holo_log::done;
use tracing::debug;

use crate::address::Address;
use crate::managed;
use crate::scaffold::Template;
use crate::stack::{Service, Stack};
use crate::stacks;

/// The fixed name of the infra stack.
pub(crate) const NAME: &str = "infra";

/// The stack that `holo docker new <address> --template <template>` uses for
/// an infra template: always `infra`, so an address may name no other stack.
pub(crate) fn target(address: &Address<'_>, template: Template) -> Result<&'static str> {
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
    managed_of(service).map(|(template, _)| template)
}

/// The template that `service` comes from, as [`template_of`] finds it,
/// with the service name its header records, which names the Compose
/// services of the file even after the folder is renamed.
fn managed_of(service: &Service) -> Option<(Template, String)> {
    match managed::inspect(service.dir()) {
        Ok(found) => found.and_then(|found| {
            found
                .header
                .built_in()
                .map(|(template, _)| (template, found.header.service))
        }),
        Err(err) => {
            debug!("not reading the template of {}: {err:#}", service.name());
            None
        }
    }
}

/// A Compose service name that a template service defines, with the folder
/// of that service and its template.
type Defined = (String, String, Template);

/// The Compose service names of `stack` that holo knows: each folder, and
/// for a template service the names its file defines. Those follow both
/// the folder and the name the header records, which differ after a rename
/// by hand. Returns the names that template services define, and every
/// name in use.
fn compose_names(stack: &Stack) -> Result<(Vec<Defined>, Vec<String>)> {
    let mut defined = Vec::new();
    let mut taken = Vec::new();
    for service in stack.services()? {
        let owner = service.name().to_owned();
        if let Some((template, recorded)) = managed_of(&service) {
            let mut bases = vec![owner.clone()];
            if recorded != owner {
                defined.push((recorded.clone(), owner.clone(), template));
                taken.push(recorded.clone());
                bases.push(recorded);
            }
            for base in bases {
                for suffix in template.helpers() {
                    defined.push((format!("{base}{suffix}"), owner.clone(), template));
                }
            }
        }
        taken.push(owner);
    }
    Ok((defined, taken))
}

/// The Compose service names that the managed template files of `stack`
/// define: each template service and its helpers.
pub(crate) fn managed_names(stack: &Stack) -> Result<BTreeSet<String>> {
    let mut names = compose_names(stack)?
        .0
        .into_iter()
        .map(|(name, _, _)| name)
        .collect::<BTreeSet<_>>();
    for service in stack.services()? {
        if managed_of(&service).is_some() {
            names.insert(service.name().to_owned());
        }
    }
    Ok(names)
}

/// Refuses a new service `name` of `stack`, registered as `stack_name`,
/// whose Compose service names clash with the ones a template service of
/// that stack defines: the new name against a template's helper, or a new
/// template's helper against a name in use. `template` is the new service's
/// template, if it has one. Compose would merge the two definitions without
/// a word.
pub(crate) fn check_compose_names(
    stack: &Stack,
    stack_name: &str,
    name: &str,
    template: Option<Template>,
) -> Result<()> {
    let (helpers, taken) = compose_names(stack)?;
    if let Some((_, owner, owner_template)) = helpers.iter().find(|(helper, ..)| helper == name) {
        bail!(
            "service name {name} is taken in the stack {stack_name}: the {t} service {owner} \
             defines a Compose service of that name; choose another name",
            t = owner_template.name()
        );
    }
    let Some(template) = template else {
        return Ok(());
    };
    for suffix in template.helpers() {
        let helper = format!("{name}{suffix}");
        if taken.contains(&helper) || helpers.iter().any(|(other, ..)| *other == helper) {
            bail!(
                "the {t} template defines the Compose service {helper}, which the stack \
                 {stack_name} already uses; choose another name for the template service",
                t = template.name()
            );
        }
    }
    Ok(())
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
pub(crate) fn check_unique(config: &Config, template: Template) -> Result<()> {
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
pub(crate) fn check(name: &str, stack: &Stack) -> Result<()> {
    match misplaced_message(name, stack)? {
        Some(message) => bail!(message),
        None => Ok(()),
    }
}

/// What [`check`] refuses, as a message, or `None` when the stack may
/// deploy. Fails only when the stack's services cannot be read.
pub(crate) fn misplaced_message(name: &str, stack: &Stack) -> Result<Option<String>> {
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
pub(crate) fn ensure(config: &mut Config) -> Result<Stack> {
    if let Some(path) = config.stacks().get(NAME) {
        return Stack::open(path).with_context(|| format!("registered stack `{NAME}`"));
    }
    let path = stacks::create(config, NAME)?;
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
}

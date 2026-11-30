//! Service addresses: how a command names a service of any registered
//! stack, as `name`, `group/name`, `stack/name` or `stack/group/name`.

use std::path::Path;

use anyhow::{Result, bail};
use holo_config::Config;
use tracing::debug;

use crate::stack::{Group, Service, Stack};
use crate::target;

const FORMS: &str = "use <name>, <group>/<name>, <stack>/<name> or <stack>/<group>/<name>, where <group> is \
     core or app";

/// A parsed service address.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Address<'a> {
    /// The address as the user gave it, for errors.
    pub(crate) text: &'a str,
    pub(crate) stack: Option<&'a str>,
    pub(crate) group: Option<Group>,
    pub(crate) name: &'a str,
}

impl<'a> Address<'a> {
    /// Parses `text`. With two parts, a first part of `core` or `app` is a
    /// group, and anything else a stack, which is why those stack names are
    /// reserved.
    pub(crate) fn parse(text: &'a str) -> Result<Self> {
        let parts: Vec<&str> = text.split('/').collect();
        if parts.iter().any(|part| part.is_empty()) {
            bail!("`{text}` is not a service address; {FORMS}");
        }
        let (stack, group, name) = match parts[..] {
            [name] => (None, None, name),
            [first, name] => match group_of(first) {
                Some(group) => (None, Some(group), name),
                None => (Some(first), None, name),
            },
            [stack, group, name] => match group_of(group) {
                Some(group) => (Some(stack), Some(group), name),
                None => bail!("`{text}` names the group `{group}`; {FORMS}"),
            },
            _ => bail!("`{text}` is not a service address; {FORMS}"),
        };
        Ok(Self {
            text,
            stack,
            group,
            name,
        })
    }
}

fn group_of(word: &str) -> Option<Group> {
    Group::ALL.into_iter().find(|group| group.as_str() == word)
}

/// The service an address found, and its stack.
pub(crate) struct Found {
    /// The stack's registered name.
    pub(crate) stack_name: String,
    pub(crate) stack: Stack,
    pub(crate) service: Service,
}

impl Found {
    /// `<stack>/<group>/<name>`, which is itself an address.
    pub(crate) fn id(&self) -> String {
        format!("{}/{}", self.stack_name, self.service.id())
    }
}

/// Finds the one service that `address` names, in the stack it names or
/// in every registered stack, in name order. A stack that is missing, is
/// no stack (such as an empty mount point), or cannot be read is skipped,
/// and named when nothing is found, so a service never hides behind it.
pub(crate) fn find(config: &Config, address: &Address<'_>) -> Result<Found> {
    let stacks = if let Some(name) = address.stack {
        let entry = config.stacks().get_key_value(name);
        vec![entry.ok_or_else(|| target::unknown(config, name))?]
    } else {
        target::ensure_registered(config)?;
        config.stacks().iter().collect()
    };
    let mut found = Vec::new();
    let mut skipped = Vec::new();
    for (name, path) in stacks {
        match matching(path, address) {
            Ok(Some((stack, services))) => {
                found.extend(services.into_iter().map(|service| Found {
                    stack_name: name.clone(),
                    stack: stack.clone(),
                    service,
                }));
            }
            Ok(None) => skipped.push(name.as_str()),
            Err(err) => {
                debug!("skipping the registered stack {name}: {err:#}");
                skipped.push(name.as_str());
            }
        }
    }
    one(address.text, found, &skipped)
}

/// The stack at `path` and its services that match `address`, or `None`
/// when the directory is no stack.
fn matching(path: &Path, address: &Address<'_>) -> Result<Option<(Stack, Vec<Service>)>> {
    let stack = Stack::locate(Some(path), path)?;
    if !stack.is_stack() {
        return Ok(None);
    }
    let services = stack.matching(address.name, address.group)?;
    Ok(Some((stack, services)))
}

fn one(text: &str, mut found: Vec<Found>, skipped: &[&str]) -> Result<Found> {
    match found.len() {
        1 => Ok(found.remove(0)),
        0 if skipped.is_empty() => {
            bail!("no service named `{text}` in the registered stacks; see `holo docker ls`")
        }
        0 => bail!(
            "no service named `{text}` in the registered stacks, and holo could not read the \
             stack {}; see `holo docker ls`",
            skipped.join(", ")
        ),
        _ => {
            let ids: Vec<String> = found.iter().map(Found::id).collect();
            bail!("`{text}` is ambiguous: use one of {}", ids.join(", "))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    fn parsed(text: &str) -> (Option<&str>, Option<Group>, &str) {
        let address = Address::parse(text).unwrap();
        (address.stack, address.group, address.name)
    }

    #[test]
    fn parses_each_form() {
        assert_eq!(parsed("web"), (None, None, "web"));
        assert_eq!(parsed("core/web"), (None, Some(Group::Core), "web"));
        assert_eq!(parsed("app/web"), (None, Some(Group::App), "web"));
        assert_eq!(parsed("home/web"), (Some("home"), None, "web"));
        assert_eq!(
            parsed("home/app/web"),
            (Some("home"), Some(Group::App), "web")
        );
    }

    #[test]
    fn refuses_other_forms_and_shows_the_accepted_ones() {
        for text in ["", "/web", "home/", "a//b", "home/lib/web", "a/b/c/d"] {
            let err = Address::parse(text).unwrap_err().to_string();
            assert!(err.contains("<stack>/<group>/<name>"), "{text}: {err}");
        }
    }

    /// The service `app/web` of a stack registered as `stack`.
    fn found(tmp: &TempDir, stack: &str) -> Found {
        let root = tmp.path().join(stack);
        fs::create_dir_all(root.join("app/web")).unwrap();
        fs::write(root.join("app/web/compose.yml"), "services: {}\n").unwrap();
        let located = Stack::locate(Some(&root), &root).unwrap();
        let service = located.matching("web", None).unwrap().remove(0);
        Found {
            stack_name: stack.to_owned(),
            stack: located,
            service,
        }
    }

    #[test]
    fn needs_exactly_one_match() {
        let tmp = TempDir::new().unwrap();
        let (a, b) = (|| found(&tmp, "a"), || found(&tmp, "b"));
        assert_eq!(one("web", vec![a()], &[]).unwrap().id(), "a/app/web");
        let err = one("web", vec![a(), b()], &[]).err().unwrap();
        assert_eq!(
            err.to_string(),
            "`web` is ambiguous: use one of a/app/web, b/app/web"
        );
        let err = one("web", Vec::new(), &[]).err().unwrap().to_string();
        assert!(err.contains("see `holo docker ls`"), "{err}");
        assert!(!err.contains("could not read"), "{err}");
        let err = one("web", Vec::new(), &["media"])
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("could not read the stack media"), "{err}");
    }
}

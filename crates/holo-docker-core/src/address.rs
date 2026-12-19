//! Service addresses: how a command names a service of any registered
//! stack, as `name` or `stack/name`.

use std::path::Path;

use anyhow::{Result, bail};
use holo_config::Config;
use tracing::debug;

use crate::stack::{Service, Stack};
use crate::target;

const FORMS: &str = "use <name> or <stack>/<name>";

/// A parsed service address.
#[derive(Debug, PartialEq, Eq)]
pub struct Address<'a> {
    /// The address as the user gave it, for errors.
    pub text: &'a str,
    /// Optional registered stack name.
    pub stack: Option<&'a str>,
    /// Service directory name.
    pub name: &'a str,
}

impl<'a> Address<'a> {
    /// Parses `text`: a name, or a stack and a name.
    ///
    /// # Errors
    ///
    /// Fails if `text` is empty, has more than one `/`, or has an empty part.
    pub fn parse(text: &'a str) -> Result<Self> {
        let parts: Vec<&str> = text.split('/').collect();
        let (stack, name) = match parts[..] {
            [name] if !name.is_empty() => (None, name),
            [stack, name] if !stack.is_empty() && !name.is_empty() => (Some(stack), name),
            _ => bail!("`{text}` is not a service address; {FORMS}"),
        };
        Ok(Self { text, stack, name })
    }
}

/// The service an address found, and its stack.
pub struct Found {
    /// The stack's registered name.
    pub stack_name: String,
    /// The opened stack containing the service.
    pub stack: Stack,
    /// The matched service directory.
    pub service: Service,
}

impl Found {
    /// `<stack>/<name>`, which is itself an address.
    #[must_use]
    pub fn id(&self) -> String {
        format!("{}/{}", self.stack_name, self.service.id())
    }
}

/// Result of searching registered stacks for a service folder.
pub enum Lookup {
    /// Exactly one service folder matched.
    Found(Found),
    /// No service folder matched; carries the user-facing error.
    Missing(anyhow::Error),
}

/// Finds the one service that `address` names, in the stack it names or
/// in every registered stack, in name order. A stack that is missing, is
/// no stack (such as an empty mount point), or cannot be read is skipped,
/// and named when nothing is found, so a service never hides behind it.
///
/// # Errors
///
/// Fails if no matching service exists, more than one matches, or the named
/// stack is unknown.
pub fn find(config: &Config, address: &Address<'_>) -> Result<Found> {
    match lookup(config, address)? {
        Lookup::Found(found) => Ok(found),
        Lookup::Missing(err) => Err(err),
    }
}

/// Like [`find`], but distinguishes an absent service folder (`Ok(Lookup::Missing)`)
/// from an unknown stack, empty registry, or ambiguous match (`Err`).
///
/// # Errors
///
/// Fails if the registry is empty, the named stack is unknown, or more than
/// one service matches.
pub fn lookup(config: &Config, address: &Address<'_>) -> Result<Lookup> {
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
    match one(address.text, found, &skipped) {
        Ok(found) => Ok(Lookup::Found(found)),
        Err(err) if err.is::<NotFound>() => Ok(Lookup::Missing(err)),
        Err(err) => Err(err),
    }
}

#[derive(Debug)]
struct NotFound(String);

impl std::fmt::Display for NotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotFound {}

/// The stack at `path` and its services that match `address`, or `None`
/// when the directory is no stack.
fn matching(path: &Path, address: &Address<'_>) -> Result<Option<(Stack, Vec<Service>)>> {
    let stack = Stack::open(path)?;
    if !stack.is_stack() {
        return Ok(None);
    }
    let services = stack.matching(address.name)?;
    Ok(Some((stack, services)))
}

fn one(text: &str, mut found: Vec<Found>, skipped: &[&str]) -> Result<Found> {
    match found.len() {
        1 => Ok(found.remove(0)),
        0 if skipped.is_empty() => Err(NotFound(format!(
            "no service named `{text}` in the registered stacks; see `holo docker ls`"
        ))
        .into()),
        0 => Err(NotFound(format!(
            "no service named `{text}` in the registered stacks, and holo could not read the \
             stack {}; see `holo docker ls`",
            skipped.join(", ")
        ))
        .into()),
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

    fn parsed(text: &str) -> (Option<&str>, &str) {
        let address = Address::parse(text).unwrap();
        (address.stack, address.name)
    }

    #[test]
    fn parses_each_form() {
        assert_eq!(parsed("web"), (None, "web"));
        assert_eq!(parsed("home/web"), (Some("home"), "web"));
        assert_eq!(parsed("app/web"), (Some("app"), "web"));
    }

    #[test]
    fn refuses_other_forms_and_shows_the_accepted_ones() {
        for text in ["", "/web", "home/", "a//b", "home/app/web", "a/b/c/d"] {
            let err = Address::parse(text).unwrap_err().to_string();
            assert!(err.contains("<name> or <stack>/<name>"), "{text}: {err}");
        }
    }

    /// The service `web` of a stack registered as `stack`.
    fn found(tmp: &TempDir, stack: &str) -> Found {
        let root = tmp.path().join(stack);
        fs::create_dir_all(root.join("web")).unwrap();
        fs::write(root.join("web/compose.yml"), "services: {}\n").unwrap();
        let located = Stack::open(&root).unwrap();
        let service = located.matching("web").unwrap().remove(0);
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
        assert_eq!(one("web", vec![a()], &[]).unwrap().id(), "a/web");
        let err = one("web", vec![a(), b()], &[]).err().unwrap();
        assert_eq!(
            err.to_string(),
            "`web` is ambiguous: use one of a/web, b/web"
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

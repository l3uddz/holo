//! Labels holo puts on what it creates, so later commands can find it.
//!
//! Every service gets [`MANAGED`] and [`STACK`] through a generated override
//! file, `compose.auto.labels.yml`, which Compose merges with the service's
//! own labels. The network holo creates gets [`MANAGED`] only, because
//! several stacks may share it.

use std::fmt::Write as _;
use std::fs;
use std::io::ErrorKind;

use anyhow::{Context as _, Result};

use crate::compose::HEADER;
use crate::files;
use crate::stack::Stack;

/// Generated override file; keep it out of version control.
pub(crate) const FILE: &str = "compose.auto.labels.yml";

/// Marks a container or network as created by holo.
pub(crate) const MANAGED: &str = "holo.managed";

/// Name of the stack a container belongs to.
pub(crate) const STACK: &str = "holo.stack";

/// Writes the override file labelling `services`. With no services there is
/// nothing to label, so no file is written.
pub(crate) fn write(stack: &Stack, services: &[String]) -> Result<()> {
    if services.is_empty() {
        return Ok(());
    }
    files::write_atomic(&stack.root().join(FILE), &render(&stack.name()?, services))
}

/// Removes the override file, so a stale one never names removed services.
pub(crate) fn remove(stack: &Stack) -> Result<()> {
    let path = stack.root().join(FILE);
    match fs::remove_file(&path) {
        Err(err) if err.kind() != ErrorKind::NotFound => {
            Err(err).with_context(|| format!("failed to remove {}", path.display()))
        }
        _ => Ok(()),
    }
}

fn render(stack_name: &str, services: &[String]) -> String {
    let stack_name = quote(stack_name);
    let mut out = format!("{HEADER}services:\n");
    for service in services {
        let service = quote(service);
        // Writing to a `String` cannot fail.
        let _ = write!(
            out,
            "  {service}:\n    labels:\n      {MANAGED}: \"true\"\n      {STACK}: {stack_name}\n"
        );
    }
    out
}

/// A YAML double-quoted scalar that Compose reads literally: `$` is escaped
/// as `$$` so it is never interpolated, and a JSON string is valid YAML.
fn quote(value: &str) -> String {
    serde_json::Value::from(value.replace('$', "$$")).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn renders_managed_and_stack_labels_for_each_service() {
        assert_eq!(
            render("my \"stack\"", &["redis".to_owned(), "web".to_owned()]),
            format!(
                "{HEADER}services:\n  \
                 \"redis\":\n    labels:\n      holo.managed: \"true\"\n      holo.stack: \"my \\\"stack\\\"\"\n  \
                 \"web\":\n    labels:\n      holo.managed: \"true\"\n      holo.stack: \"my \\\"stack\\\"\"\n"
            )
        );
    }

    #[test]
    fn dollar_signs_are_not_interpolated() {
        assert_eq!(quote("a${SECRET}b"), "\"a$${SECRET}b\"");
    }

    #[test]
    fn writes_nothing_without_services_and_removes_stale_files() {
        let tmp = TempDir::new().unwrap();
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();

        write(&stack, &[]).unwrap();
        assert!(!tmp.path().join(FILE).exists());

        write(&stack, &["redis".to_owned()]).unwrap();
        assert!(tmp.path().join(FILE).is_file());

        remove(&stack).unwrap();
        remove(&stack).unwrap();
        assert!(!tmp.path().join(FILE).exists());
    }
}

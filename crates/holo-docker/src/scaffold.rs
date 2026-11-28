//! `holo docker new`: create a service from holo's opinionated template.
//!
//! The template follows holo's conventions so a new service deploys cleanly:
//! it runs as the configured user, keeps its data under `data_dir`, and gets
//! holo's labels and network at deploy time. The file is the user's to edit.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context as _, Result, bail, ensure};

use crate::compose::yaml_string;
use crate::files;
use crate::stack::{Group, SERVICE_FILE, Stack};

/// Creates `<group>/<name>/compose.yml` in `stack` and returns its path.
pub(crate) fn create(stack: &Stack, group: Group, name: &str, image: &str) -> Result<PathBuf> {
    ensure!(
        is_service_name(name),
        "service name `{name}` must start with a lowercase letter or digit and contain only \
         lowercase letters, digits, '_' and '-'"
    );
    ensure!(
        !image.is_empty() && !image.chars().any(char::is_whitespace),
        "image must be a non-empty reference without whitespace, such as nginx:1.27"
    );

    let dir = stack.root().join(group.as_str()).join(name);
    let path = dir.join(SERVICE_FILE);
    if path.exists() {
        bail!("{} already exists", path.display());
    }

    fs::create_dir_all(&dir).with_context(|| format!("failed to create {}", dir.display()))?;
    files::write_atomic(&path, &render(group, name, image))?;
    Ok(path)
}

/// Compose service names, kept lowercase so they also work as hostnames.
fn is_service_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
}

fn render(group: Group, name: &str, image: &str) -> String {
    let group = group.as_str();
    let image = yaml_string(image);
    format!(
        r#"# {group}/{name}: created by `holo docker new`. Edit freely.
#
# At deploy time holo adds the holo.managed and holo.stack labels, puts the
# service on the stack's network (`holo config get docker_network`), and
# creates missing bind-mount paths under ${{HOLO_DATA_DIR}}.
services:
  {name}:
    image: {image}
    container_name: {name}
    hostname: {name}
    restart: unless-stopped
    # Runs as the user from `holo config set uid <uid>` and `gid <gid>`.
    user: "${{HOLO_UID:?run holo config set uid <uid>}}:${{HOLO_GID:?run holo config set gid <gid>}}"
    environment:
      - TZ=${{HOLO_TIMEZONE:-UTC}}
    volumes:
      # Persistent data lives under data_dir. Change /config to the path the
      # image keeps its data in.
      - ${{HOLO_DATA_DIR}}/{name}:/config
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn empty_stack() -> (TempDir, Stack) {
        let tmp = TempDir::new().unwrap();
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();
        (tmp, stack)
    }

    #[test]
    fn creates_a_service_from_the_template() {
        let (tmp, stack) = empty_stack();

        let path = create(&stack, Group::App, "whoami", "traefik/whoami:v1.10").unwrap();

        assert_eq!(path, tmp.path().join("app/whoami/compose.yml"));
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# app/whoami: created by `holo docker new`."));
        assert!(text.contains("\n  whoami:\n    image: \"traefik/whoami:v1.10\"\n"));
        assert!(text.contains("      - ${HOLO_DATA_DIR}/whoami:/config\n"));
        assert_eq!(stack.find("whoami").unwrap().id(), "app/whoami");
    }

    #[test]
    fn refuses_to_overwrite_an_existing_service() {
        let (_tmp, stack) = empty_stack();
        create(&stack, Group::Core, "redis", "redis:7").unwrap();
        let err = create(&stack, Group::Core, "redis", "redis:8").unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
    }

    #[test]
    fn rejects_invalid_names_and_images() {
        let (_tmp, stack) = empty_stack();
        for name in ["", "Web", "-web", "we b", "a/b", "a.b"] {
            assert!(create(&stack, Group::App, name, "nginx").is_err(), "{name}");
        }
        assert!(create(&stack, Group::App, "web", "").is_err());
        assert!(create(&stack, Group::App, "web", "nginx latest").is_err());
    }
}

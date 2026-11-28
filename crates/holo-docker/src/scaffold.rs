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
use crate::stack::{Group, SERVICE_FILE, Stack, is_dns_label};

/// Creates `<group>/<name>/compose.yml` in `stack` and returns its path.
pub(crate) fn create(stack: &Stack, group: Group, name: &str, image: &str) -> Result<PathBuf> {
    ensure!(
        is_dns_label(name),
        "service name `{name}` must be a lowercase DNS label: 1 to 63 lowercase letters, \
         digits and '-', starting and ending with a letter or digit"
    );
    ensure!(
        is_image_reference(image),
        "`{image}` is not an image reference such as nginx:1.27, \
         ghcr.io/owner/app:v1 or registry:5000/app@sha256:<digest>"
    );
    // Service names are unique across groups: Compose would merge the two.
    for existing in Group::ALL {
        let dir = stack.root().join(existing.as_str()).join(name);
        if dir.exists() {
            bail!("{} already exists", dir.display());
        }
    }

    let dir = stack.root().join(group.as_str()).join(name);
    fs::create_dir_all(&dir).with_context(|| format!("failed to create {}", dir.display()))?;
    let path = dir.join(SERVICE_FILE);
    files::write_atomic(&path, &render(group, name, image))?;
    Ok(path)
}

/// A basic check of `[registry[:port]/]path[:tag][@algorithm:digest]`: it
/// catches typos such as an empty tag, not every invalid reference.
fn is_image_reference(image: &str) -> bool {
    let (name, digest) = match image.split_once('@') {
        Some((name, digest)) => (name, Some(digest)),
        None => (image, None),
    };
    let (repository, tag) = match name.rsplit_once(':') {
        Some((repository, tag)) if !tag.contains('/') => (repository, Some(tag)),
        _ => (name, None),
    };
    is_repository(repository) && tag.is_none_or(is_tag) && digest.is_none_or(is_digest)
}

fn is_repository(repository: &str) -> bool {
    !repository.is_empty()
        && repository.split('/').all(|part| {
            !part.is_empty()
                && part.chars().all(|c| {
                    c.is_ascii_lowercase()
                        || c.is_ascii_digit()
                        || matches!(c, '.' | '_' | '-' | ':')
                })
        })
}

fn is_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn is_digest(digest: &str) -> bool {
    digest
        .split_once(':')
        .is_some_and(|(algorithm, hex)| !algorithm.is_empty() && !hex.is_empty())
}

/// Every value is quoted, so names such as `123` or `true` stay strings.
fn render(group: Group, name: &str, image: &str) -> String {
    let group = group.as_str();
    let service = yaml_string(name);
    let hostname = yaml_string(&format!("{name}.internal"));
    let image = yaml_string(image);
    format!(
        r#"# {group}/{name}: created by `holo docker new`. Edit freely.
#
# At deploy time holo adds the holo.managed and holo.stack labels, puts the
# service on the stack's network (`holo config get docker_network`), and
# creates missing bind-mount paths under ${{HOLO_DATA_DIR}}. To change this
# service on one host only, put the changes in compose.local.yml next to this
# file; holo merges it over this one.
services:
  {service}:
    image: {image}
    container_name: {service}
    # Other containers on the stack's network reach it by this name.
    hostname: {hostname}
    restart: unless-stopped
    # Runs as the user from `holo config set uid <uid>` and `gid <gid>`.
    user: "${{HOLO_UID:?run holo config set uid <uid>}}:${{HOLO_GID:?run holo config set gid <gid>}}"
    environment:
      - TZ=${{HOLO_TIMEZONE:-UTC}}
    volumes:
      # Persistent data lives under data_dir. Change /config to the path the
      # image keeps its data in.
      - type: bind
        source: ${{HOLO_DATA_DIR}}/{name}
        target: /config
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
        for expected in [
            "\n  \"whoami\":\n    image: \"traefik/whoami:v1.10\"\n",
            "        source: ${HOLO_DATA_DIR}/whoami\n",
            "    container_name: \"whoami\"\n",
            "    hostname: \"whoami.internal\"\n",
            "put the changes in compose.local.yml next to this",
        ] {
            assert!(text.contains(expected), "{expected}");
        }
        assert!(!tmp.path().join("app/whoami/compose.local.yml").exists());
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
    fn refuses_a_name_used_in_the_other_group() {
        let (_tmp, stack) = empty_stack();
        create(&stack, Group::Core, "web", "redis").unwrap();
        assert!(create(&stack, Group::App, "web", "nginx").is_err());
    }

    #[test]
    fn checks_image_references() {
        for image in [
            "nginx",
            "nginx:1.27",
            "ghcr.io/owner/app:v1",
            "registry:5000/app",
            "registry:5000/app:1.0@sha256:abc",
            "app@sha256:abc",
        ] {
            assert!(is_image_reference(image), "{image}");
        }
        for image in ["", "nginx:", "nginx@", "Nginx", "/nginx", "a//b", "x@sha"] {
            assert!(!is_image_reference(image), "{image}");
        }
    }

    #[test]
    fn rejects_invalid_names_and_images() {
        let (_tmp, stack) = empty_stack();
        let long = "a".repeat(64);
        for name in [
            "", "Web", "-web", "web-", "web_ui", "we b", "a/b", "a.b", &long,
        ] {
            assert!(create(&stack, Group::App, name, "nginx").is_err(), "{name}");
        }
        assert!(create(&stack, Group::App, "web", "").is_err());
        assert!(create(&stack, Group::App, "web", "nginx latest").is_err());
    }
}

//! The generated include file and `docker compose` invocations.

use std::fs;

use anyhow::{Context as _, Result};

use crate::exec::Cmd;
use crate::stack::{COMPOSE_FILE, Service, Stack};

/// Generated, gitignored include list.
pub(crate) const AUTO_FILE: &str = "compose.auto.yml";

/// Renders the include file. The output is byte-for-byte what the original
/// `stack.sh` produced, so existing stacks see no change.
fn render<'a>(enabled: impl IntoIterator<Item = &'a Service>) -> String {
    let mut out = String::from("include:\n");
    let header_len = out.len();
    for service in enabled {
        out.push_str("  - ./");
        out.push_str(&service.compose_path());
        out.push('\n');
    }
    if out.len() == header_len {
        "# No core/* or app/* compose.yml found\n".to_owned()
    } else {
        out
    }
}

/// Writes the include file for enabled services and returns their ids.
pub(crate) fn generate(stack: &Stack) -> Result<Vec<String>> {
    let services = stack.services()?;
    let enabled: Vec<&Service> = services.iter().filter(|s| s.is_enabled()).collect();
    let path = stack.root().join(AUTO_FILE);
    fs::write(&path, render(enabled.iter().copied()))
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(enabled.iter().map(|s| s.id()).collect())
}

/// `docker compose -f compose.yml -f compose.auto.yml <args>`.
pub(crate) fn command<'a>(args: impl IntoIterator<Item = &'a str>) -> Cmd {
    let base = ["compose", "-f", COMPOSE_FILE, "-f", AUTO_FILE];
    Cmd::new("docker", base.into_iter().chain(args))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn stack_with(services: &[&str], disabled: &[&str]) -> (TempDir, Stack) {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join(COMPOSE_FILE), "").unwrap();
        for service in services {
            let dir = tmp.path().join(service);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(COMPOSE_FILE), "").unwrap();
        }
        for service in disabled {
            fs::write(tmp.path().join(service).join(".disabled"), "").unwrap();
        }
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();
        (tmp, stack)
    }

    #[test]
    fn renders_stack_sh_format() {
        let (tmp, stack) = stack_with(
            &["core/redis", "core/cloudflared", "app/plex", "app/dozzle"],
            &["app/plex"],
        );
        let ids = generate(&stack).unwrap();
        assert_eq!(ids, ["core/cloudflared", "core/redis", "app/dozzle"]);
        assert_eq!(
            fs::read_to_string(tmp.path().join(AUTO_FILE)).unwrap(),
            "include:\n  - ./core/cloudflared/compose.yml\n  - ./core/redis/compose.yml\n  - ./app/dozzle/compose.yml\n"
        );
    }

    #[test]
    fn renders_placeholder_when_nothing_is_enabled() {
        let (tmp, stack) = stack_with(&["app/plex"], &["app/plex"]);
        assert_eq!(generate(&stack).unwrap(), Vec::<String>::new());
        assert_eq!(
            fs::read_to_string(tmp.path().join(AUTO_FILE)).unwrap(),
            "# No core/* or app/* compose.yml found\n"
        );
    }

    #[test]
    fn compose_command_uses_base_and_auto_files() {
        assert_eq!(
            command(["up", "-d"]).to_string(),
            "docker compose -f compose.yml -f compose.auto.yml up -d"
        );
    }
}

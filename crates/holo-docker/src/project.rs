//! One folder for each Compose project.
//!
//! Docker keeps one set of Compose project names for all its users. Two stack
//! folders with the same name share a project, and `up -d --remove-orphans`
//! from one of them removes the containers of the other. Before `up` and
//! `down` change anything, holo lists the project's containers with the
//! folder Compose started each one from. It refuses a folder outside the
//! stack or in another registered stack nested inside it.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use tracing::debug;

use holo_templates::infra;

use crate::exec::Cmd;
use crate::interrupt::Interrupt;
use crate::registry::{StackNesting, stack_nesting};

/// The Compose label that holds the folder a container was started from.
const FOLDER_LABEL: &str = "com.docker.compose.project.working_dir";

/// Fails when a container of `project` comes from outside `root` or from
/// another registered stack nested within `root`. `env` is the environment
/// of `docker compose`, and `registry` holds every registered stack.
pub(crate) fn check(
    env: &[(String, String)],
    root: &Path,
    stack: &str,
    project: &str,
    registry: &BTreeMap<String, PathBuf>,
    interrupt: &Interrupt,
) -> Result<()> {
    let own = root
        .canonicalize()
        .with_context(|| format!("could not resolve the stack folder {}", root.display()))?;
    let filter = format!("label=com.docker.compose.project={project}");
    let format = format!("{{{{.ID}}}} {{{{.Label \"{FOLDER_LABEL}\"}}}}");
    let out = Cmd::new(
        "docker",
        [
            "ps",
            "-a",
            "--no-trunc",
            "--filter",
            &filter,
            "--format",
            &format,
        ],
    )
    .interrupt(interrupt)
    .envs(env)
    .output(root)
    .with_context(|| format!("could not list the containers of the Compose project {project}"))?;
    let inner = inner_stacks(&own, stack, registry);
    let other = out
        .lines()
        .filter_map(parse_line)
        .map(|(_, folder)| folder)
        .find(|folder| another_folder(folder, Path::new(folder).canonicalize(), &own, &inner));
    if let Some(folder) = other {
        bail!(clash(&Clash {
            stack,
            project,
            folder,
            named: folder_project(root).is_some_and(|name| name != project),
            registered: registered(folder, registry, stack),
        }));
    }
    debug!("no other folder uses the Compose project {project}");
    Ok(())
}

fn inner_stacks(own: &Path, stack: &str, registry: &BTreeMap<String, PathBuf>) -> Vec<PathBuf> {
    stack_nesting(own, registry)
        .filter_map(|nesting| match nesting {
            StackNesting::Inner { name, resolved, .. } if name != stack => Some(resolved),
            _ => None,
        })
        .collect()
}

/// One line of the listing: the container ID, then its folder label, which
/// may hold spaces and may be empty. A blank line gives `None`.
fn parse_line(line: &str) -> Option<(&str, &str)> {
    if line.trim().is_empty() {
        return None;
    }
    Some(line.split_once(' ').unwrap_or((line, "")))
}

/// Whether the folder label `label`, which resolved to `resolved`, names a
/// folder outside the canonical stack folder `own` or inside an `inner`
/// registered stack. A missing label and a vanished folder don't count.
/// An unreadable folder could belong to another user, so other errors count.
fn another_folder(
    label: &str,
    resolved: io::Result<PathBuf>,
    own: &Path,
    inner: &[PathBuf],
) -> bool {
    if label.is_empty() {
        return false;
    }
    match resolved {
        Ok(folder) => !folder.starts_with(own) || inner.iter().any(|root| folder.starts_with(root)),
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            debug!("a container of the project comes from {label}, which is gone: {err}");
            false
        }
        Err(_) => true,
    }
}

/// The project name that Compose derives from the folder `root`: its name
/// in lowercase, without any character other than `a-z`, `0-9`, `_` and
/// `-`, and without a leading `_` or `-`.
fn folder_project(root: &Path) -> Option<String> {
    let name = root.file_name()?.to_str()?.to_lowercase();
    let kept: String = name
        .chars()
        .filter(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '_' | '-'))
        .collect();
    Some(kept.trim_start_matches(['_', '-']).to_owned())
}

/// The registered stack other than `stack` whose folder is `folder`. A
/// folder that holo can't resolve is no registered stack.
fn registered<'a>(
    folder: &str,
    registry: &'a BTreeMap<String, PathBuf>,
    stack: &str,
) -> Option<&'a str> {
    let folder = Path::new(folder).canonicalize().ok()?;
    registry
        .iter()
        .find(|(name, path)| *name != stack && path.canonicalize().is_ok_and(|path| path == folder))
        .map(|(name, _)| name.as_str())
}

/// A clash with the containers of `folder`, and what decides the hint.
struct Clash<'a> {
    stack: &'a str,
    project: &'a str,
    folder: &'a str,
    /// Whether `name:` or `COMPOSE_PROJECT_NAME`, not the folder name, gave
    /// the project its name.
    named: bool,
    /// The registered stack that `folder` holds, if any.
    registered: Option<&'a str>,
}

/// The error for a clash, with the fix that fits the stack.
fn clash(clash: &Clash<'_>) -> String {
    let Clash {
        stack,
        project,
        folder,
        ..
    } = *clash;
    let head = format!(
        "containers of {folder} also use the Compose project {project}, and Compose would \
         remove or stop them as this stack's own"
    );
    let fix = if stack == infra::NAME {
        format!(
            "the host-wide services run once per host, so only one user keeps an infra stack: \
             unregister this one with `holo stack rm {stack}`; a rename doesn't help, because \
             the template containers and networks have fixed names"
        )
    } else if clash.named {
        format!(
            "the project name {project} comes from `name:` in the stack's compose.yml or from \
             COMPOSE_PROJECT_NAME, not from its folder, so change it to a name that no other \
             folder uses"
        )
    } else {
        format!(
            "give this stack another folder name (`holo stack rm {stack}`, move the folder, \
             then `holo stack add <new path>`), or set `name:` in the stack's compose.yml to a \
             name that no other folder uses"
        )
    };
    let other = clash.registered.map_or_else(
        || {
            format!(
                "if {folder} is an old copy of this stack, run `docker compose -p {project} \
                 down` first"
            )
        },
        |other| format!("{folder} is the registered stack `{other}`, so keep its containers"),
    );
    format!("{head}; {fix}; {other}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_id_and_the_folder() {
        assert_eq!(
            parse_line("c1 /srv/my stack"),
            Some(("c1", "/srv/my stack"))
        );
        // Docker prints a space before an empty label; some fakes don't.
        assert_eq!(parse_line("c1 "), Some(("c1", "")));
        assert_eq!(parse_line("c1"), Some(("c1", "")));
        assert_eq!(parse_line(""), None);
        assert_eq!(parse_line("  "), None);
    }

    #[test]
    fn decides_which_folder_is_another() {
        use io::ErrorKind::{InvalidData, NotADirectory, NotFound, PermissionDenied};
        let own = Path::new("/srv/stack");
        let resolved: [(&str, Result<&str, io::ErrorKind>, bool); 11] = [
            // The stack folder, through a link, and a folder inside it.
            ("/srv/stack", Ok("/srv/stack"), false),
            ("/srv/link", Ok("/srv/stack"), false),
            ("/srv/stack/plex", Ok("/srv/stack/plex"), false),
            // Any other folder, also one that only shares the prefix.
            ("/srv/other", Ok("/srv/other"), true),
            ("/srv/stack2", Ok("/srv/stack2"), true),
            ("/srv", Ok("/srv"), true),
            // No label, or a folder that is gone.
            ("", Err(NotFound), false),
            ("/srv/old", Err(NotFound), false),
            ("/srv/file/x", Err(NotADirectory), false),
            // A folder holo may not read, or any other error.
            ("/home/other/stack", Err(PermissionDenied), true),
            ("/srv/x", Err(InvalidData), true),
        ];
        for (label, result, expected) in resolved {
            let result = result.map(PathBuf::from).map_err(io::Error::from);
            assert_eq!(another_folder(label, result, own, &[]), expected, "{label}");
        }
    }

    #[test]
    fn resolves_real_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("stack");
        std::fs::create_dir_all(root.join("plex")).unwrap();
        let inner = root.join("collections/Media");
        let inner_service = inner.join("web");
        std::fs::create_dir_all(&inner_service).unwrap();
        let inner_roots = [inner.canonicalize().unwrap()];
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        let own = root.canonicalize().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let check = |path: &Path| {
            let label = path.to_str().unwrap();
            another_folder(label, path.canonicalize(), &own, &inner_roots)
        };
        assert!(!check(&root));
        assert!(!check(&link));
        assert!(!check(&root.join("plex")));
        assert!(check(&inner));
        assert!(check(&inner_service));
        assert!(!check(&dir.path().join("gone")));
        assert!(!check(&file.join("below")));
        assert!(check(dir.path()));
    }

    fn hint(stack: &str, named: bool, registered: Option<&str>) -> String {
        clash(&Clash {
            stack,
            project: stack,
            folder: "/srv/other/x",
            named,
            registered,
        })
    }

    #[test]
    fn derives_the_project_name_from_the_folder_as_compose_does() {
        // Checked against Docker Compose 5.8.1.
        for (folder, project) in [
            ("/srv/My.Stack", "mystack"),
            ("/srv/_lead", "lead"),
            ("/srv/-dash", "dash"),
            ("/srv/Ünï Côde", "ncde"),
            ("/srv/a b_c-D9", "ab_c-d9"),
            ("/srv/123", "123"),
        ] {
            assert_eq!(
                folder_project(Path::new(folder)).as_deref(),
                Some(project),
                "{folder}"
            );
        }
        assert_eq!(folder_project(Path::new("/")), None);
    }

    #[test]
    fn finds_the_registered_stack_of_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("a/media"), dir.path().join("b/media"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&two, &link).unwrap();
        let registry = BTreeMap::from([
            ("media".to_owned(), one.clone()),
            ("copy".to_owned(), link),
            ("gone".to_owned(), dir.path().join("gone")),
        ]);
        let found = |folder: &Path, stack| registered(folder.to_str().unwrap(), &registry, stack);
        assert_eq!(found(&two, "media"), Some("copy"));
        // The stack itself, a folder holo can't resolve, and an unknown one.
        assert_eq!(found(&one, "media"), None);
        assert_eq!(found(&dir.path().join("gone"), "media"), None);
        assert_eq!(found(dir.path(), "media"), None);
    }

    #[test]
    fn says_how_to_fix_a_clash() {
        let message = hint("media", false, None);
        for part in [
            "containers of /srv/other/x also use the Compose project media",
            "`holo stack rm media`",
            "`holo stack add <new path>`",
            "set `name:`",
            "`docker compose -p media down`",
        ] {
            assert!(message.contains(part), "{part}: {message}");
        }
        let message = hint("infra", false, None);
        for part in [
            "only one user keeps an infra stack",
            "`holo stack rm infra`",
            "`docker compose -p infra down`",
            "a rename doesn't help",
        ] {
            assert!(message.contains(part), "{part}: {message}");
        }
        assert!(!message.contains("holo stack add"), "{message}");
    }

    #[test]
    fn a_name_set_by_hand_asks_for_another_name() {
        let named = hint("media", true, None);
        for part in ["comes from `name:`", "COMPOSE_PROJECT_NAME", "change it"] {
            assert!(named.contains(part), "{part}: {named}");
        }
        assert!(!named.contains("holo stack add"), "{named}");
        assert!(named.contains("`docker compose -p media down`"), "{named}");
    }

    #[test]
    fn a_registered_stack_gets_no_down_offer() {
        let live = hint("media", false, Some("copy"));
        assert!(
            live.contains("/srv/other/x is the registered stack `copy`, so keep its containers"),
            "{live}"
        );
        assert!(!live.contains("docker compose -p"), "{live}");
        assert!(live.contains("holo stack add"), "{live}");
        let infra = hint("infra", false, Some("copy"));
        assert!(!infra.contains("docker compose -p"), "{infra}");
        assert!(infra.contains("a rename doesn't help"), "{infra}");
    }

    #[test]
    fn inner_stacks_excludes_same_stack_name_and_keeps_other_nested_stacks() {
        let tmp = tempfile::tempdir().unwrap();
        let outer = tmp.path().join("outer");
        let same = outer.join("same");
        let other = outer.join("other");
        std::fs::create_dir_all(&same).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let own = outer.canonicalize().unwrap();
        let registry = BTreeMap::from([
            ("apps".to_owned(), same),
            ("nested".to_owned(), other.clone()),
        ]);
        assert_eq!(
            inner_stacks(&own, "apps", &registry),
            vec![other.canonicalize().unwrap()]
        );
    }
}

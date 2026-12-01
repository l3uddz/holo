//! One folder for each Compose project.
//!
//! Docker keeps one set of Compose project names for all its users. Two stack
//! folders with the same name share a project, and `up -d --remove-orphans`
//! from one of them removes the containers of the other. Before `up` and
//! `down` change anything, holo lists the project's containers with the
//! folder Compose started each one from, and refuses a folder outside the
//! stack folder.

use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use tracing::debug;

use crate::exec::Cmd;
use crate::infra;

/// The Compose label that holds the folder a container was started from.
const FOLDER_LABEL: &str = "com.docker.compose.project.working_dir";

/// Fails when a container of `project` comes from a folder outside `root`,
/// the folder of the registered stack `stack`. `env` is the environment of
/// `docker compose`.
pub(crate) fn check(
    env: &[(String, String)],
    root: &Path,
    stack: &str,
    project: &str,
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
    .envs(env)
    .output(root)
    .with_context(|| format!("could not list the containers of the Compose project {project}"))?;
    let other = out
        .lines()
        .filter_map(parse_line)
        .map(|(_, folder)| folder)
        .find(|folder| another_folder(folder, Path::new(folder).canonicalize(), &own));
    if let Some(folder) = other {
        bail!(clash(stack, project, folder));
    }
    debug!("no other folder uses the Compose project {project}");
    Ok(())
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
/// folder outside the canonical stack folder `own`. A missing label and a
/// folder that is gone don't count. Any other error counts: a folder that
/// holo may not read is most likely another user's.
fn another_folder(label: &str, resolved: io::Result<PathBuf>, own: &Path) -> bool {
    if label.is_empty() {
        return false;
    }
    match resolved {
        Ok(folder) => !folder.starts_with(own),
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

/// The error for a clash with `folder`, with the fix that fits the stack.
fn clash(stack: &str, project: &str, folder: &str) -> String {
    let head = format!(
        "containers of {folder} also use the Compose project {project}, and Compose would \
         remove or stop them as this stack's own"
    );
    let old_copy = format!(
        "if {folder} is an old copy of this stack, run `docker compose -p {project} down` first"
    );
    if stack == infra::NAME {
        format!(
            "{head}; the host-wide services run once per host, so only one user keeps an infra \
             stack: unregister this one with `holo stack rm {stack}`, or, {old_copy}; a rename \
             doesn't help, because the template containers and networks have fixed names"
        )
    } else {
        format!(
            "{head}; give this stack another folder name (`holo stack rm {stack}`, move the \
             folder, then `holo stack add <new path>`), or set `name:` in the stack's \
             compose.yml; {old_copy}"
        )
    }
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
            assert_eq!(another_folder(label, result, own), expected, "{label}");
        }
    }

    #[test]
    fn resolves_real_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("stack");
        std::fs::create_dir_all(root.join("plex")).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        let own = root.canonicalize().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let check = |path: &Path| {
            let label = path.to_str().unwrap();
            another_folder(label, path.canonicalize(), &own)
        };
        assert!(!check(&root));
        assert!(!check(&link));
        assert!(!check(&root.join("plex")));
        assert!(!check(&dir.path().join("gone")));
        assert!(!check(&file.join("below")));
        assert!(check(dir.path()));
    }

    #[test]
    fn says_how_to_fix_a_clash() {
        let message = clash("media", "media", "/srv/other/media");
        for part in [
            "containers of /srv/other/media also use the Compose project media",
            "`holo stack rm media`",
            "`holo stack add <new path>`",
            "set `name:`",
            "`docker compose -p media down`",
        ] {
            assert!(message.contains(part), "{part}: {message}");
        }
        let message = clash("infra", "infra", "/srv/other/infra");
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
}

//! `holo stack`: register Docker stacks so commands can target them by name.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail, ensure};
use clap::{Args, Subcommand};
use holo_config::Config;
use holo_log::done;
use tracing::debug;

use crate::stack::{Group, SERVICE_FILE, Stack, clean, logical_cwd};

/// Service directory names of every registered stack other than `stack`,
/// each mapped to the registered name of the stack that has it. Stacks share
/// `docker_network` and `tunnel_network`, so a service name must be unique
/// across them. A registered stack that cannot be read is skipped.
pub(crate) fn services_elsewhere(config: &Config, stack: &Stack) -> BTreeMap<String, String> {
    let here = stack.root().canonicalize().ok();
    let mut names = BTreeMap::new();
    for (stack_name, path) in config.stacks() {
        if path.canonicalize().ok() == here && here.is_some() {
            continue;
        }
        let services = Stack::locate(Some(path), path).and_then(|other| other.services());
        match services {
            Ok(services) => {
                for service in services {
                    names
                        .entry(service.name().to_owned())
                        .or_insert_with(|| stack_name.clone());
                }
            }
            Err(err) => debug!("not checking service names of stack {stack_name}: {err:#}"),
        }
    }
    names
}

/// What the DNS records of a stack need to know about the registry.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Registry {
    /// Whether a registered stack other than this one has `name` as its
    /// directory name, as stored or after canonicalization, so their
    /// records would carry one marker.
    pub(crate) clash: bool,
    /// Service directory names of the other registered stacks, each mapped
    /// to that stack's directory name. `Err` names a registered stack that
    /// cannot be read strictly.
    pub(crate) elsewhere: Result<BTreeMap<String, String>, String>,
}

/// Reads the registry for the DNS records of `stack`, whose marker name is
/// `name`.
pub(crate) fn registry(config: &Config, stack: &Stack, name: &str) -> Registry {
    let here = stack.root().canonicalize().ok();
    let mut clash = false;
    let mut elsewhere = Ok(BTreeMap::new());
    for path in config.stacks().values() {
        let canonical = path.canonicalize().ok();
        let same = here.is_some() && canonical == here;
        if !same && has_name(path, canonical.as_deref(), name) {
            clash = true;
        }
        if same {
            continue;
        }
        if let Ok(names) = &mut elsewhere {
            match strict_services(path) {
                Ok(services) => {
                    let owner = dir_name(path);
                    for service in services {
                        names.entry(service).or_insert_with(|| owner.clone());
                    }
                }
                Err(()) => elsewhere = Err(dir_name(path)),
            }
        }
    }
    Registry { clash, elsewhere }
}

/// Whether `path`, as stored or canonical, has the directory name `name`.
fn has_name(path: &Path, canonical: Option<&Path>, name: &str) -> bool {
    let named = |path: &Path| path.file_name().is_some_and(|file| file == name);
    named(path) || canonical.is_some_and(named)
}

/// The directory name of `path`, for log lines.
fn dir_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The service directory names of the stack at `path`, read strictly. A
/// stack that is missing, has an entry holo cannot read, or has no service,
/// no group directory and no base `compose.yml`, such as an empty mount
/// point, cannot be read. A directory in `core` or `app` counts also without its
/// `compose.yml`, such as one that is being restored.
fn strict_services(path: &Path) -> Result<Vec<String>, ()> {
    let stack = Stack::locate(Some(path), path).map_err(drop)?;
    let mut names = readable_services(&stack).ok_or(())?;
    names.extend(group_dirs(stack.root())?.into_iter().map(|(name, _)| name));
    Ok(names)
}

/// The directories in `core` and `app` of `stack` that hold no
/// `compose.yml`, or `None` when the stack cannot be read strictly or is
/// empty.
pub(crate) fn unfinished_services(stack: &Stack) -> Option<BTreeSet<String>> {
    readable_services(stack)?;
    let mut unfinished = BTreeSet::new();
    for (name, dir) in group_dirs(stack.root()).ok()? {
        if !std::fs::exists(dir.join(SERVICE_FILE)).ok()? {
            unfinished.insert(name);
        }
    }
    Some(unfinished)
}

/// The names and paths of the visible directories in the group directories
/// of the stack at `root`. Any entry that cannot be read is an error.
fn group_dirs(root: &Path) -> Result<Vec<(String, PathBuf)>, ()> {
    let mut names = Vec::new();
    for group in Group::ALL {
        let entries = match std::fs::read_dir(root.join(group.as_str())) {
            Ok(entries) => entries,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            Err(_) => return Err(()),
        };
        for entry in entries {
            let entry = entry.map_err(drop)?;
            let name = entry.file_name().into_string().map_err(drop)?;
            let path = entry.path();
            // Follows a link, so a link whose target cannot be read, such
            // as one on a mount that is down, is an error.
            if !name.starts_with('.') && std::fs::metadata(&path).map_err(drop)?.is_dir() {
                names.push((name, path));
            }
        }
    }
    Ok(names)
}

/// The service directory names of `stack`, or `None` when it cannot be read
/// strictly or is not a stack, such as an empty mount point. A new stack
/// with only its group directories has none.
pub(crate) fn readable_services(stack: &Stack) -> Option<Vec<String>> {
    let services = stack.services_strictly().ok()?;
    if services.is_empty() && !stack.is_stack() {
        return None;
    }
    Some(
        services
            .iter()
            .map(|service| service.name().to_owned())
            .collect(),
    )
}

/// Arguments for `holo stack`.
#[derive(Debug, Args)]
pub struct StackArgs {
    #[command(subcommand)]
    command: StackCommand,
}

#[derive(Debug, Subcommand)]
enum StackCommand {
    /// Register a stack directory
    Add {
        /// Stack directory
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Name to register it as [default: the directory name]
        #[arg(long)]
        name: Option<String>,
    },
    /// List registered stacks
    Ls,
    /// Unregister a stack; its files are left alone
    Rm {
        /// Registered name
        name: String,
    },
}

/// Runs a `holo stack` subcommand against `config`.
///
/// # Errors
///
/// Returns an error when a directory is not a stack, a name is invalid,
/// taken or unknown, or the config file cannot be saved.
pub fn run_stack(args: &StackArgs, mut config: Config) -> Result<()> {
    match &args.command {
        StackCommand::Add { dir, name } => add(&mut config, dir, name.as_deref()),
        StackCommand::Ls => list(&config),
        StackCommand::Rm { name } => remove(&mut config, name),
    }
}

fn add(config: &mut Config, dir: &Path, name: Option<&str>) -> Result<()> {
    let stack = Stack::locate(Some(&clean(&logical_cwd()?.join(dir))), dir)?;
    ensure!(
        stack.is_stack(),
        "{} is not a stack: it has no core/ or app/ folder and no compose.yml",
        stack.root().display()
    );

    let path = stack.root().to_path_buf();
    if let Some(enclosing) = enclosing_stack(&path) {
        bail!(
            "{} is a service of the stack at {}; register that stack instead",
            path.display(),
            enclosing.display()
        );
    }
    let name = match name {
        Some(name) => name.to_owned(),
        None => stack.name()?,
    };
    config.add_stack(&name, &path)?;
    done!("registered stack `{name}` at {}", path.display());
    Ok(())
}

/// The stack `path` is a service directory of, if any: its parent is a
/// group directory of a stack.
fn enclosing_stack(path: &Path) -> Option<&Path> {
    let group = path.parent()?;
    let is_group = Group::ALL
        .iter()
        .any(|g| group.file_name() == Some(g.as_str().as_ref()));
    let root = group.parent()?;
    let stack = Stack::locate(Some(root), root).ok()?;
    (is_group && !stack.services().ok()?.is_empty()).then_some(root)
}

fn list(config: &Config) -> Result<()> {
    let width = config.stacks().keys().map(String::len).max().unwrap_or(0) + 2;
    let mut out = io::stdout().lock();
    for (name, path) in config.stacks() {
        let missing = if path.is_dir() { "" } else { " (missing)" };
        writeln!(out, "{name:<width$}{}{missing}", path.display())?;
    }
    Ok(())
}

fn remove(config: &mut Config, name: &str) -> Result<()> {
    ensure!(
        config.remove_stack(name)?,
        "no stack named `{name}` is registered"
    );
    done!("unregistered stack `{name}`; its files were left alone");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn tree(paths: &[&str]) -> TempDir {
        let tmp = TempDir::new().unwrap();
        for path in paths {
            let dir = tmp.path().join(path);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("compose.yml"), "services: {}\n").unwrap();
        }
        tmp
    }

    fn config_with(tmp: &TempDir, stacks: &[(&str, &str)]) -> Config {
        let mut config = Config::load_from(tmp.path().join("c.toml"), |_| None).unwrap();
        for (name, path) in stacks {
            config.add_stack(name, &tmp.path().join(path)).unwrap();
        }
        config
    }

    fn located(tmp: &TempDir, path: &str) -> Stack {
        Stack::locate(Some(&tmp.path().join(path)), tmp.path()).unwrap()
    }

    #[test]
    fn registry_maps_services_to_directory_names() {
        let tmp = tree(&["here/app/web", "srv/media/app/plex"]);
        let config = config_with(&tmp, &[("here", "here"), ("home", "srv/media")]);
        let found = registry(&config, &located(&tmp, "here"), "here");
        assert!(!found.clash);
        assert_eq!(
            found.elsewhere,
            Ok(BTreeMap::from([("plex".to_owned(), "media".to_owned())]))
        );
    }

    #[test]
    fn registry_cannot_read_missing_or_empty_stacks() {
        let tmp = tree(&["here/app/web", "gone/app/x"]);
        let config = config_with(&tmp, &[("here", "here"), ("gone", "gone")]);
        fs::remove_dir_all(tmp.path().join("gone")).unwrap();
        let found = registry(&config, &located(&tmp, "here"), "here");
        assert_eq!(found.elsewhere, Err("gone".to_owned()));

        let tmp = tree(&["here/app/web", "empty/app/x"]);
        let config = config_with(&tmp, &[("here", "here"), ("empty", "empty")]);
        fs::remove_dir_all(tmp.path().join("empty/app")).unwrap();
        let found = registry(&config, &located(&tmp, "here"), "here");
        assert_eq!(found.elsewhere, Err("empty".to_owned()));
    }

    #[test]
    fn registry_sees_another_stack_with_this_name() {
        let tmp = tree(&["one/media/app/a", "two/media/app/b"]);
        let config = config_with(&tmp, &[("media", "one/media")]);
        assert!(registry(&config, &located(&tmp, "two/media"), "media").clash);
        assert!(!registry(&config, &located(&tmp, "one/media"), "media").clash);
    }

    #[test]
    fn registry_sees_a_missing_stack_with_this_name() {
        let tmp = tree(&["one/media/app/a", "two/media/app/b"]);
        let config = config_with(&tmp, &[("media", "one/media")]);
        fs::remove_dir_all(tmp.path().join("one")).unwrap();
        assert!(registry(&config, &located(&tmp, "two/media"), "media").clash);
    }

    #[cfg(unix)]
    #[test]
    fn registry_compares_link_and_target_names() {
        let tmp = tree(&["data/media/app/a", "other/media/app/b", "here/app/c"]);
        std::os::unix::fs::symlink(tmp.path().join("data/media"), tmp.path().join("link")).unwrap();
        let config = config_with(&tmp, &[("link", "link")]);
        // A registered link whose target has the name.
        assert!(registry(&config, &located(&tmp, "other/media"), "media").clash);
        // The same stack through its target, and through the link itself.
        assert!(!registry(&config, &located(&tmp, "data/media"), "media").clash);
        assert!(!registry(&config, &located(&tmp, "link"), "link").clash);
        // A link named after another registered stack.
        std::os::unix::fs::symlink(tmp.path().join("here"), tmp.path().join("other/link")).unwrap();
        assert!(registry(&config, &located(&tmp, "other/link"), "link").clash);
    }

    #[test]
    fn a_service_directory_without_its_file_still_counts_elsewhere() {
        let tmp = tree(&["here/app/web", "there/app/db"]);
        fs::create_dir_all(tmp.path().join("there/app/plex")).unwrap();
        fs::create_dir_all(tmp.path().join("there/app/.hidden")).unwrap();
        let config = config_with(&tmp, &[("here", "here"), ("there", "there")]);
        let found = registry(&config, &located(&tmp, "here"), "here");
        let names: Vec<String> = found.elsewhere.unwrap().into_keys().collect();
        assert_eq!(names, ["db", "plex"]);
    }

    #[test]
    fn unfinished_services_are_directories_without_their_file() {
        let tmp = tree(&["s/app/web"]);
        fs::create_dir_all(tmp.path().join("s/core/plex")).unwrap();
        fs::write(tmp.path().join("s/app/notes.txt"), "").unwrap();
        let found = unfinished_services(&located(&tmp, "s")).unwrap();
        assert_eq!(found.into_iter().collect::<Vec<_>>(), ["plex"]);
        // A complete directory of the same name in the other group does
        // not hide it.
        fs::create_dir_all(tmp.path().join("s/app/plex")).unwrap();
        fs::write(tmp.path().join("s/app/plex/compose.yml"), "services: {}\n").unwrap();
        let found = unfinished_services(&located(&tmp, "s")).unwrap();
        assert_eq!(found.into_iter().collect::<Vec<_>>(), ["plex"]);
    }

    #[test]
    fn a_broken_link_in_a_group_is_unreadable() {
        let tmp = tree(&["s/app/web"]);
        std::os::unix::fs::symlink(tmp.path().join("gone"), tmp.path().join("s/app/plex")).unwrap();
        assert_eq!(unfinished_services(&located(&tmp, "s")), None);
    }

    #[test]
    fn a_new_stack_with_only_group_directories_is_readable() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir_all(tmp.path().join("s/app")).unwrap();
        assert_eq!(readable_services(&located(&tmp, "s")), Some(Vec::new()));
        assert_eq!(
            unfinished_services(&located(&tmp, "s")),
            Some(BTreeSet::new())
        );
        // An empty root, such as a mount point that is down, is not.
        fs::create_dir_all(tmp.path().join("empty")).unwrap();
        assert_eq!(readable_services(&located(&tmp, "empty")), None);
    }

    #[test]
    fn a_group_directory_link_to_nothing_is_not_a_stack() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir_all(tmp.path().join("s")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("gone"), tmp.path().join("s/app")).unwrap();
        assert_eq!(readable_services(&located(&tmp, "s")), None);
    }

    #[test]
    fn registry_reads_a_new_stack_as_one_without_services() {
        let tmp = tree(&["here/app/web"]);
        fs::create_dir_all(tmp.path().join("media/core")).unwrap();
        fs::create_dir_all(tmp.path().join("media/app")).unwrap();
        let config = config_with(&tmp, &[("here", "here"), ("media", "media")]);
        let found = registry(&config, &located(&tmp, "here"), "here");
        assert_eq!(found.elsewhere, Ok(BTreeMap::new()));
    }

    #[test]
    fn readable_services_needs_a_service_or_a_base_file() {
        let tmp = tree(&["s/app/web"]);
        assert_eq!(
            readable_services(&located(&tmp, "s")),
            Some(vec!["web".to_owned()])
        );
        fs::remove_dir_all(tmp.path().join("s/app")).unwrap();
        assert_eq!(readable_services(&located(&tmp, "s")), None);
        fs::write(tmp.path().join("s/compose.yml"), "services: {}\n").unwrap();
        assert_eq!(readable_services(&located(&tmp, "s")), Some(Vec::new()));
    }

    #[test]
    fn services_elsewhere_skips_this_stack_and_unreadable_ones() {
        let tmp = TempDir::new().unwrap();
        for service in ["here/app/web", "there/app/web", "there/core/db"] {
            let dir = tmp.path().join(service);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("compose.yml"), "services: {}\n").unwrap();
        }
        let mut config = Config::load_from(tmp.path().join("c.toml"), |_| None).unwrap();
        config.add_stack("here", &tmp.path().join("here")).unwrap();
        config
            .add_stack("there", &tmp.path().join("there"))
            .unwrap();
        config.add_stack("gone", &tmp.path().join("gone")).unwrap();
        let here = Stack::locate(Some(&tmp.path().join("here")), tmp.path()).unwrap();

        let names = services_elsewhere(&config, &here);

        assert_eq!(
            names.into_iter().collect::<Vec<_>>(),
            [
                ("db".to_owned(), "there".to_owned()),
                ("web".to_owned(), "there".to_owned())
            ]
        );
    }
}

//! `holo stack`: register Docker stacks so commands can target them by name.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use clap::{Args, Subcommand};
use holo_config::Config;
use holo_log::{done, note};
use tracing::debug;

use crate::stack::{Group, SERVICE_FILE, Stack, clean};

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
        if !fs::exists(dir.join(SERVICE_FILE)).ok()? {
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
        let entries = match fs::read_dir(root.join(group.as_str())) {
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
            if !name.starts_with('.') && fs::metadata(&path).map_err(drop)?.is_dir() {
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
    /// Create a stack in `stacks_dir` and register it
    New {
        /// Name of the stack and of its folder: lowercase letters, digits,
        /// '-' and '_'
        name: String,
    },
    /// Register a stack directory
    Add {
        /// A stack's name in `stacks_dir`, or an absolute path such as
        /// /srv/media
        #[arg(value_name = "NAME_OR_PATH")]
        target: String,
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
        StackCommand::New { name } => new_stack(&mut config, name),
        StackCommand::Add { target, name } => add(&mut config, target, name.as_deref()),
        StackCommand::Ls => list(&config),
        StackCommand::Rm { name } => remove(&mut config, name),
    }
}

/// The error when `stacks_dir` has no value.
const NO_STACKS_DIR: &str = "stacks_dir has no value because HOME is not set; set it with `holo config set stacks_dir <dir>`";

/// Creates the stack `name` in `stacks_dir`, with empty group directories,
/// and registers it. It never uses an existing path, and leaves no stack
/// directory behind when it fails.
fn new_stack(config: &mut Config, name: &str) -> Result<()> {
    check_new_name(name)?;
    check_reserved(name)?;
    let home = config.stacks_dir().context(NO_STACKS_DIR)?;
    check_free(config, name)?;
    let path = home.join(name);
    fs::create_dir_all(&home).with_context(|| format!("failed to create {}", home.display()))?;
    let created = create_stack_dirs(&path, name)?;
    if let Err(err) = config.add_stack(name, &path) {
        remove_created(&created);
        return Err(err);
    }
    done!(
        "created and registered stack `{name}` at {}",
        path.display()
    );
    note!("add a service with `holo docker new {name}/<service> --image <image>`");
    Ok(())
}

/// A new stack's name is its directory name, and so its Compose project:
/// Compose takes it unchanged only when it has lowercase letters, digits,
/// `-` and `_`, and starts with a letter or digit.
fn check_new_name(name: &str) -> Result<()> {
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let mut chars = name.chars();
    ensure!(
        chars.next().is_some_and(allowed) && chars.all(|c| allowed(c) || matches!(c, '-' | '_')),
        "stack name `{name}` must start with a lowercase letter or digit and use only lowercase \
         letters, digits, '-' and '_'"
    );
    Ok(())
}

/// A stack may not be named after a group: the service address
/// `core/<name>` or `app/<name>` names a group.
fn check_reserved(name: &str) -> Result<()> {
    ensure!(
        Group::ALL.iter().all(|group| group.as_str() != name),
        "the stack name `{name}` is reserved for the service group; choose another name"
    );
    Ok(())
}

/// Checks the registry before anything is created; registering checks
/// again under the lock.
fn check_free(config: &Config, name: &str) -> Result<()> {
    ensure!(
        !config.stacks().contains_key(name),
        "a stack named `{name}` is already registered"
    );
    if let Some((other, path)) = config
        .stacks()
        .iter()
        .find(|(_, path)| path.file_name().is_some_and(|file| file == name))
    {
        bail!(
            "stack `{other}` ({}) is already Compose project `{name}`; choose another name",
            path.display()
        );
    }
    Ok(())
}

/// Creates `path` and its group directories, and returns them in the
/// order they were made. `path` must not exist yet, not even as a link.
fn create_stack_dirs(path: &Path, name: &str) -> Result<Vec<PathBuf>> {
    fs::create_dir(path).map_err(|err| match err.kind() {
        io::ErrorKind::AlreadyExists => anyhow!(
            "{} already exists; to register a stack that is there, run `holo stack add {name}`",
            path.display()
        ),
        _ => anyhow!(err).context(format!("failed to create {}", path.display())),
    })?;
    let mut created = vec![path.to_path_buf()];
    for group in Group::ALL {
        let dir = path.join(group.as_str());
        if let Err(err) = fs::create_dir(&dir) {
            remove_created(&created);
            return Err(err).with_context(|| format!("failed to create {}", dir.display()));
        }
        created.push(dir);
    }
    Ok(created)
}

/// Removes the empty directories that `holo stack new` created, newest
/// first. Never removes anything else, so a directory that is no longer
/// empty stays.
fn remove_created(created: &[PathBuf]) {
    for dir in created.iter().rev() {
        if let Err(err) = fs::remove_dir(dir) {
            debug!("could not remove {}: {err}", dir.display());
        }
    }
}

/// The directory `holo stack add <target>` means: a bare name, without
/// `/` and not `.` or `..`, is a stack in `stacks_dir`, and anything else
/// must be an absolute path. holo never reads the current folder.
fn add_target(config: &Config, target: &str) -> Result<PathBuf> {
    if let Some(name) = bare_name(target) {
        let home = config.stacks_dir().with_context(|| {
            format!("{NO_STACKS_DIR}, or give an absolute path such as /srv/{name}")
        })?;
        return Ok(home.join(name));
    }
    let path = Path::new(target);
    ensure!(
        path.is_absolute(),
        "give a stack name in stacks_dir or an absolute path, such as /srv/media"
    );
    Ok(clean(path))
}

/// `target` when it is a stack name: no `/`, and not `.` or `..`.
fn bare_name(target: &str) -> Option<&str> {
    Some(target).filter(|target| {
        !target.is_empty() && !target.contains('/') && !matches!(*target, "." | "..")
    })
}

fn add(config: &mut Config, target: &str, name: Option<&str>) -> Result<()> {
    let path = add_target(config, target)?;
    let stack = Stack::locate(Some(&path), &path)?;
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
    check_reserved(&name)?;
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
    fn a_new_stack_name_is_a_compose_project_name() {
        for ok in ["media", "edge-1", "0x", "a_b"] {
            assert!(check_new_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "Media", "-media", "_media", "a.b", "a b", "a/b", "é"] {
            assert!(check_new_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_a_bare_name_is_read_from_stacks_dir() {
        for name in ["base", "media.old"] {
            assert_eq!(bare_name(name), Some(name));
        }
        for path in [".", "..", "./base", "base/", "/srv/base", "../base", ""] {
            assert_eq!(bare_name(path), None, "{path}");
        }
    }

    #[test]
    fn stack_dirs_are_new_and_a_failed_registration_removes_them() {
        let tmp = tree(&["one/media/app/web"]);
        let path = tmp.path().join("home/media");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let created = create_stack_dirs(&path, "media").unwrap();
        assert_eq!(created, [path.clone(), path.join("core"), path.join("app")]);
        // Another stack with the directory name won the race.
        let mut config = config_with(&tmp, &[("media", "one/media")]);
        assert!(config.add_stack("other", &path).is_err());
        remove_created(&created);
        assert!(!path.exists());
        assert!(path.parent().unwrap().is_dir());
    }

    #[test]
    fn new_stack_removes_its_folders_when_another_command_registered_the_name() {
        let tmp = tree(&["srv/media/app/web"]);
        let home = tmp.path().join("home");
        let mut first = config_with(&tmp, &[]);
        first
            .set(holo_config::Key::StacksDir, home.to_str().unwrap())
            .unwrap();
        // Another holo registers `media` after the first loaded its config.
        let mut second = config_with(&tmp, &[]);
        second
            .add_stack("media", &tmp.path().join("srv/media"))
            .unwrap();
        let err = new_stack(&mut first, "media").unwrap_err();
        assert!(
            format!("{err:#}").contains("Compose project `media`"),
            "{err:#}"
        );
        assert!(!home.join("media").exists());
        assert!(home.is_dir());
    }

    #[test]
    fn stack_dirs_never_take_an_existing_path() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir(tmp.path().join("dir")).unwrap();
        fs::write(tmp.path().join("file"), "").unwrap();
        std::os::unix::fs::symlink(tmp.path().join("gone"), tmp.path().join("link")).unwrap();
        for name in ["dir", "file", "link"] {
            let err = create_stack_dirs(&tmp.path().join(name), name).unwrap_err();
            assert!(
                format!("{err:#}").contains("already exists"),
                "{name}: {err:#}"
            );
        }
        assert!(!tmp.path().join("gone").exists());
        assert!(!tmp.path().join("dir/core").exists());
    }

    #[test]
    fn removing_created_dirs_keeps_one_that_is_no_longer_empty() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("media");
        let created = create_stack_dirs(&path, "media").unwrap();
        fs::write(path.join("app/notes"), "").unwrap();
        remove_created(&created);
        assert!(path.join("app/notes").is_file());
        assert!(!path.join("core").exists());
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

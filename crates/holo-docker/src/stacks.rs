//! `holo stack`: register Docker stacks so commands can target them by name.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use clap::{Args, Subcommand};
use holo_config::Config;
use holo_log::{done, note};
use tracing::{debug, warn};

use crate::stack::{MARKER, SERVICE_FILE, Stack, clean, is_skipped};
use crate::{infra, target};

/// Service directory names of every registered stack other than the one at
/// `here`, each mapped to the registered name of the stack that has it.
/// Service names must be unique across registered stacks (for addresses,
/// routes, and link networks). A registered stack that cannot be read is
/// skipped. Without `here`, such as for a stack not created yet, every
/// registered stack counts.
pub(crate) fn services_elsewhere(config: &Config, here: Option<&Path>) -> BTreeMap<String, String> {
    let here = here.and_then(|path| path.canonicalize().ok());
    let mut names = BTreeMap::new();
    for (stack_name, path) in config.stacks() {
        if path.canonicalize().ok() == here && here.is_some() {
            continue;
        }
        let services = Stack::open(path).and_then(|other| other.services());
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
#[cfg(test)]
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

/// Whether another registered stack than `stack` has `name` as its directory
/// name, as stored or after canonicalization, without scanning stack contents.
pub(crate) fn name_clashes(config: &Config, stack: &Stack, name: &str) -> bool {
    let here = stack.root().canonicalize().ok();
    config.stacks().values().any(|path| {
        let canonical = path.canonicalize().ok();
        let same = here.is_some() && canonical == here;
        !same && has_name(path, canonical.as_deref(), name)
    })
}

/// Service directory names of the other registered stacks, each mapped to
/// that stack's directory name, read strictly. `Err` names a registered stack
/// that cannot be read strictly.
pub(crate) fn elsewhere_strict(
    config: &Config,
    stack: &Stack,
) -> Result<BTreeMap<String, String>, String> {
    let here = stack.root().canonicalize().ok();
    let mut names = BTreeMap::new();
    for path in config.stacks().values() {
        let canonical = path.canonicalize().ok();
        if here.is_some() && canonical == here {
            continue;
        }
        let owner = dir_name(path);
        match strict_services(path) {
            Ok(services) => {
                for service in services {
                    names.entry(service).or_insert_with(|| owner.clone());
                }
            }
            Err(err) => {
                debug!("cannot read registered stack {owner} strictly: {err:#}");
                return Err(owner);
            }
        }
    }
    Ok(names)
}

/// Reads the registry for the DNS records of `stack`, whose marker name is
/// `name`.
#[cfg(test)]
pub(crate) fn registry(config: &Config, stack: &Stack, name: &str) -> Registry {
    Registry {
        clash: name_clashes(config, stack, name),
        elsewhere: elsewhere_strict(config, stack),
    }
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
/// stack that is missing, has the old layout, has an entry holo cannot
/// read, or is no stack, such as an empty mount point, cannot be read. A
/// directory in the root counts also without its `compose.yml`, such as one
/// that is being restored.
fn strict_services(path: &Path) -> Result<Vec<String>> {
    let stack = Stack::open(path)?;
    let mut names = readable_services(&stack)
        .ok_or_else(|| anyhow!("{} is not a readable stack", path.display()))?;
    names.extend(root_dirs(stack.root())?.into_iter().map(|(name, _)| name));
    Ok(names)
}

/// The directories in the root of `stack` that hold no `compose.yml`, or
/// `None` when the stack cannot be read strictly or is no stack.
pub(crate) fn unfinished_services(stack: &Stack) -> Option<BTreeSet<String>> {
    readable_services(stack)?;
    let mut unfinished = BTreeSet::new();
    for (name, dir) in root_dirs(stack.root()).ok()? {
        if !fs::exists(dir.join(SERVICE_FILE)).ok()? {
            unfinished.insert(name);
        }
    }
    Some(unfinished)
}

/// The names and paths of the directories in the stack root that holo does
/// not skip. Any entry that cannot be read is an error. Hidden entries and
/// non-directory files are skipped before requiring UTF-8 names.
fn root_dirs(root: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(root).with_context(|| format!("failed to read {}", root.display()))? {
        let entry = entry.with_context(|| format!("failed to read {}", root.display()))?;
        let file_name = entry.file_name();
        if file_name.as_encoded_bytes().starts_with(b".") || file_name == "lost+found" {
            continue;
        }
        let path = entry.path();
        // Follows a link, so a link whose target cannot be read, such as
        // one on a mount that is down, is an error.
        if !fs::metadata(&path)
            .with_context(|| format!("failed to inspect {}", path.display()))?
            .is_dir()
        {
            continue;
        }
        let name = file_name
            .into_string()
            .map_err(|_| anyhow!("directory name in {} is not UTF-8", root.display()))?;
        if !is_skipped(&name) {
            names.push((name, path));
        }
    }
    Ok(names)
}

/// The service directory names of `stack`, or `None` when it cannot be read
/// strictly or is not a stack, such as an empty mount point. A new stack
/// with only its marker has none.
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
    Ls {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Unregister a stack; its files are left alone
    Rm {
        /// Registered name
        name: String,
    },
    /// Include a disabled stack in `holo docker up` again
    Enable {
        /// Registered name
        name: String,
    },
    /// Keep a stack out of `holo docker up`; its containers keep running
    ///
    /// Disabling `infra` also keeps `holo docker up` from starting or
    /// updating the host-wide services: the tunnel, the proxy and autoheal.
    Disable {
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
        StackCommand::Ls { json: true } => {
            holo_config::write_stacks_json(&config, &mut io::stdout().lock())
        }
        StackCommand::Ls { json: false } => {
            holo_config::write_stacks(&config, &mut io::stdout().lock())
        }
        StackCommand::Rm { name } => remove(&mut config, name),
        StackCommand::Enable { name } => set_enabled(&config, name, true),
        StackCommand::Disable { name } => set_enabled(&config, name, false),
    }
}

/// `holo stack enable` and `disable`: change only the stack's state, never
/// its containers.
fn set_enabled(config: &Config, name: &str, enabled: bool) -> Result<()> {
    let path = config
        .stacks()
        .get(name)
        .ok_or_else(|| target::unknown(config, name))?;
    let stack =
        Stack::open_registered(name, path).with_context(|| format!("registered stack `{name}`"))?;
    let state = if enabled { "enabled" } else { "disabled" };
    if !stack.set_enabled(enabled)? {
        note!("stack `{name}` is already {state}");
    } else if enabled {
        done!("stack `{name}` enabled; run `holo docker up {name}` to start it");
    } else {
        done!(
            "stack `{name}` disabled; `holo docker up` skips it now; run `holo docker down {name}` \
             to stop its containers"
        );
        if name == infra::NAME {
            warn!(
                "`{name}` holds the host-wide services; while it is disabled, `holo docker up` \
                 does not start or update the tunnel, the proxy or autoheal"
            );
        }
    }
    Ok(())
}

/// The error when `stacks_dir` has no value.
const NO_STACKS_DIR: &str = "stacks_dir has no value because HOME is not set; set it with `holo config set stacks_dir <dir>`";
const MOVE_STACKS_DIR: &str = "; set stacks_dir to a folder outside that stack";

/// `holo stack new`: creates and registers the stack `name`, and says how
/// to add a service.
fn new_stack(config: &mut Config, name: &str) -> Result<()> {
    let path = create(config, name)?;
    done!(
        "created and registered stack `{name}` at {}",
        path.display()
    );
    note!("add a service with `holo docker new {name}/<service> --image <image>`");
    Ok(())
}

/// Creates the stack `name` in `stacks_dir`, with its marker, registers it
/// and returns its path. It never uses an existing path, and leaves no
/// stack directory behind when it fails.
pub(crate) fn create(config: &mut Config, name: &str) -> Result<PathBuf> {
    check_new_name(name)?;
    let home = config.stacks_dir().context(NO_STACKS_DIR)?;
    check_free(config, name)?;
    let path = home.join(name);
    check_stack_nesting(&path, config.stacks(), MOVE_STACKS_DIR)?;
    fs::create_dir_all(&home).with_context(|| format!("failed to create {}", home.display()))?;
    create_stack_dir(&path, name)?;
    if let Err(err) = config.add_stack_checked(name, &path, |stacks| {
        check_stack_nesting(&path, stacks, MOVE_STACKS_DIR)
    }) {
        remove_created(&path);
        return Err(err);
    }
    Ok(path)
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

/// Checks the registry before anything is created; registering checks
/// again under the lock.
fn check_free(config: &Config, name: &str) -> Result<()> {
    config.check_stack_name_free(name)?;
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

/// Creates `path` with its marker. `path` must not exist yet, not even as
/// a link.
fn create_stack_dir(path: &Path, name: &str) -> Result<()> {
    fs::create_dir(path).map_err(|err| match err.kind() {
        io::ErrorKind::AlreadyExists => anyhow!(
            "{} already exists; to register a stack that is there, run `holo stack add {name}`",
            path.display()
        ),
        _ => anyhow!(err).context(format!("failed to create {}", path.display())),
    })?;
    let marker = path.join(MARKER);
    if let Err(err) = fs::write(&marker, "") {
        remove_created(path);
        return Err(err).with_context(|| format!("failed to create {}", marker.display()));
    }
    Ok(())
}

/// Removes the marker and the stack directory that `holo stack new`
/// created. Never removes anything else, so a directory that is no longer
/// empty stays.
fn remove_created(path: &Path) {
    let marker = path.join(MARKER);
    if let Err(err) = fs::remove_file(&marker) {
        debug!("could not remove {}: {err}", marker.display());
    }
    if let Err(err) = fs::remove_dir(path) {
        debug!("could not remove {}: {err}", path.display());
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
    ensure!(
        path.file_name().is_some(),
        "a stack path cannot be the filesystem root (`/`)"
    );
    let stack = Stack::open(&path)?;
    ensure!(
        stack.is_stack(),
        "{} is not a stack: it has no service, no compose.yml and no {MARKER}; to start a new \
         stack there, remove the empty folder and run `holo stack new <name>`",
        stack.root().display()
    );

    let path = stack.root().to_path_buf();
    if let Some(enclosing) = enclosing_stack(config, &path) {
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
    config.check_stack_name_free(&name)?;
    config.add_stack_checked(&name, &path, |stacks| {
        check_stack_nesting(&path, stacks, "")
    })?;
    if let Err(err) = stack.mark() {
        if let Err(rollback) = config.remove_stack(&name) {
            warn!("could not roll back stack `{name}` after marker write failed: {rollback:#}");
        }
        return Err(err);
    }
    done!("registered stack `{name}` at {}", path.display());
    Ok(())
}

/// The stack `path` is a service directory of, if any: `path` holds a
/// `compose.yml`, and its parent is a registered stack or holds the marker.
/// A parent that merely has services is no sign, because a stack with a
/// base `compose.yml` in `stacks_dir` would make `stacks_dir` look like one.
fn enclosing_stack<'a>(config: &Config, path: &'a Path) -> Option<&'a Path> {
    let parent = path.parent()?;
    if !path.join(SERVICE_FILE).is_file() {
        return None;
    }
    let canonical = parent.canonicalize().ok();
    let registered = config
        .stacks()
        .values()
        .any(|stack| canonical.is_some() && stack.canonicalize().ok() == canonical);
    (registered || parent.join(MARKER).is_file()).then_some(parent)
}

pub(crate) enum StackNesting<'a> {
    Outer {
        name: &'a str,
        path: &'a Path,
    },
    Inner {
        name: &'a str,
        path: &'a Path,
        resolved: PathBuf,
    },
}

// Keep the original path if no ancestor can be resolved.
fn resolve_stack_path(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|ancestor| {
            let resolved = ancestor.canonicalize().ok()?;
            let rest = path.strip_prefix(ancestor).ok()?;
            Some(resolved.join(rest))
        })
        .unwrap_or_else(|| path.to_path_buf())
}

/// Finds registered stacks that contain `path` or are inside it.
pub(crate) fn stack_nesting<'a>(
    path: &Path,
    registry: &'a BTreeMap<String, PathBuf>,
) -> impl Iterator<Item = StackNesting<'a>> + use<'a> {
    let here = resolve_stack_path(path);
    registry.iter().filter_map(move |(name, path)| {
        let resolved = resolve_stack_path(path);
        if resolved == here {
            None
        } else if resolved.starts_with(&here) {
            Some(StackNesting::Inner {
                name,
                path,
                resolved,
            })
        } else if here.starts_with(&resolved) {
            Some(StackNesting::Outer { name, path })
        } else {
            None
        }
    })
}

fn check_stack_nesting(
    path: &Path,
    registry: &BTreeMap<String, PathBuf>,
    hint: &str,
) -> Result<()> {
    let resolved = resolve_stack_path(path);
    if let Some((name, registered)) = registry
        .iter()
        .find(|(_, registered)| resolve_stack_path(registered) == resolved)
    {
        bail!(
            "{} is already registered as `{name}` ({})",
            path.display(),
            registered.display()
        );
    }
    let Some(nesting) = stack_nesting(path, registry).next() else {
        return Ok(());
    };
    let clash = match nesting {
        StackNesting::Outer { name, path: outer } => {
            format!(
                "{} is inside stack `{name}` ({}); holo does not support a stack inside another stack{hint}",
                path.display(),
                outer.display()
            )
        }
        StackNesting::Inner {
            name, path: inner, ..
        } => {
            format!(
                "stack `{name}` ({}) is inside {}; holo does not support a stack inside another stack",
                inner.display(),
                path.display()
            )
        }
    };
    bail!("{clash}")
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
        Stack::open(&tmp.path().join(path)).unwrap()
    }

    #[test]
    fn registry_maps_services_to_directory_names() {
        let tmp = tree(&["here/web", "srv/media/plex"]);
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
        let tmp = tree(&["here/web", "gone/x"]);
        let config = config_with(&tmp, &[("here", "here"), ("gone", "gone")]);
        fs::remove_dir_all(tmp.path().join("gone")).unwrap();
        let found = registry(&config, &located(&tmp, "here"), "here");
        assert_eq!(found.elsewhere, Err("gone".to_owned()));

        let tmp = tree(&["here/web", "empty/x"]);
        let config = config_with(&tmp, &[("here", "here"), ("empty", "empty")]);
        fs::remove_dir_all(tmp.path().join("empty/x")).unwrap();
        let found = registry(&config, &located(&tmp, "here"), "here");
        assert_eq!(found.elsewhere, Err("empty".to_owned()));
    }

    #[test]
    fn registry_sees_another_stack_with_this_name() {
        let tmp = tree(&["one/media/a", "two/media/b"]);
        let config = config_with(&tmp, &[("media", "one/media")]);
        assert!(registry(&config, &located(&tmp, "two/media"), "media").clash);
        assert!(!registry(&config, &located(&tmp, "one/media"), "media").clash);
    }

    #[test]
    fn registry_sees_a_missing_stack_with_this_name() {
        let tmp = tree(&["one/media/a", "two/media/b"]);
        let config = config_with(&tmp, &[("media", "one/media")]);
        fs::remove_dir_all(tmp.path().join("one")).unwrap();
        assert!(registry(&config, &located(&tmp, "two/media"), "media").clash);
    }

    #[cfg(unix)]
    #[test]
    fn registry_compares_link_and_target_names() {
        let tmp = tree(&["data/media/a", "other/media/b", "here/c"]);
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
        let tmp = tree(&["here/web", "there/db"]);
        fs::create_dir_all(tmp.path().join("there/plex")).unwrap();
        fs::create_dir_all(tmp.path().join("there/.hidden")).unwrap();
        fs::create_dir_all(tmp.path().join("there/lost+found")).unwrap();
        let config = config_with(&tmp, &[("here", "here"), ("there", "there")]);
        let found = registry(&config, &located(&tmp, "here"), "here");
        let names: Vec<String> = found.elsewhere.unwrap().into_keys().collect();
        assert_eq!(names, ["db", "plex"]);
    }

    #[test]
    fn unfinished_services_are_directories_without_their_file() {
        let tmp = tree(&["s/web"]);
        fs::create_dir_all(tmp.path().join("s/plex")).unwrap();
        fs::create_dir_all(tmp.path().join("s/.git")).unwrap();
        fs::write(tmp.path().join("s/notes.txt"), "").unwrap();
        let found = unfinished_services(&located(&tmp, "s")).unwrap();
        assert_eq!(found.into_iter().collect::<Vec<_>>(), ["plex"]);
    }

    #[test]
    fn a_broken_link_in_a_group_is_unreadable() {
        let tmp = tree(&["s/web"]);
        std::os::unix::fs::symlink(tmp.path().join("gone"), tmp.path().join("s/plex")).unwrap();
        assert_eq!(unfinished_services(&located(&tmp, "s")), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_lost_found_holo_may_not_enter_is_skipped() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tree(&["s/web"]);
        let lost = tmp.path().join("s/lost+found");
        fs::create_dir(&lost).unwrap();
        fs::set_permissions(&lost, fs::Permissions::from_mode(0o000)).unwrap();
        let found = unfinished_services(&located(&tmp, "s"));
        let readable = readable_services(&located(&tmp, "s"));
        fs::set_permissions(&lost, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(found, Some(BTreeSet::new()));
        assert_eq!(readable, Some(vec!["web".to_owned()]));
    }

    #[test]
    fn a_new_stack_with_only_its_marker_is_readable() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir_all(tmp.path().join("s")).unwrap();
        fs::write(tmp.path().join("s").join(MARKER), "").unwrap();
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
    fn a_link_to_nothing_alone_is_not_a_stack() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir_all(tmp.path().join("s")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("gone"), tmp.path().join("s/plex")).unwrap();
        assert_eq!(readable_services(&located(&tmp, "s")), None);
    }

    #[test]
    fn an_old_stack_cannot_be_read() {
        let tmp = tree(&["here/web"]);
        let old = tmp.path().join("old").join("app").join("plex");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("compose.yml"), "services: {}\n").unwrap();
        let config = config_with(&tmp, &[("here", "here"), ("old", "old")]);
        let found = registry(&config, &located(&tmp, "here"), "here");
        assert_eq!(found.elsewhere, Err("old".to_owned()));
    }

    #[test]
    fn registry_reads_a_new_stack_as_one_without_services() {
        let tmp = tree(&["here/web"]);
        fs::create_dir_all(tmp.path().join("media")).unwrap();
        fs::write(tmp.path().join("media").join(MARKER), "").unwrap();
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
        let tmp = tree(&["one/media/web"]);
        let path = tmp.path().join("home/media");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        create_stack_dir(&path, "media").unwrap();
        let entries: Vec<_> = fs::read_dir(&path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries, [MARKER]);
        // Another stack with the directory name won the race.
        let mut config = config_with(&tmp, &[("media", "one/media")]);
        assert!(config.add_stack("other", &path).is_err());
        remove_created(&path);
        assert!(!path.exists());
        assert!(path.parent().unwrap().is_dir());
    }

    #[test]
    fn new_stack_removes_its_folders_when_another_command_registered_the_name() {
        let tmp = tree(&["srv/media/web"]);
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
            format!("{err:#}").contains("a stack named `media` is already registered"),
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
            let err = create_stack_dir(&tmp.path().join(name), name).unwrap_err();
            assert!(
                format!("{err:#}").contains("already exists"),
                "{name}: {err:#}"
            );
        }
        assert!(!tmp.path().join("gone").exists());
        assert!(!tmp.path().join("dir").join(MARKER).exists());
    }

    #[test]
    fn removing_created_dirs_keeps_one_that_is_no_longer_empty() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("media");
        create_stack_dir(&path, "media").unwrap();
        fs::write(path.join("notes"), "").unwrap();
        remove_created(&path);
        assert!(path.join("notes").is_file());
        assert!(!path.join(MARKER).exists());
    }

    #[test]
    fn a_service_folder_is_one_of_a_registered_or_marked_stack() {
        let tmp = tree(&["srv/stack/plex", "home/infra/caddy"]);
        fs::write(tmp.path().join("home/infra/compose.yml"), "").unwrap();
        let plex = tmp.path().join("srv/stack/plex");
        let infra = tmp.path().join("home/infra");
        // Neither parent is registered or marked: a base file in a stack of
        // `stacks_dir` must not make `stacks_dir` a stack.
        let config = config_with(&tmp, &[]);
        assert_eq!(enclosing_stack(&config, &infra), None);
        assert_eq!(enclosing_stack(&config, &plex), None);
        let config = config_with(&tmp, &[("stack", "srv/stack")]);
        let stack = tmp.path().join("srv/stack");
        assert_eq!(enclosing_stack(&config, &plex), Some(stack.as_path()));
        fs::write(tmp.path().join("home").join(MARKER), "").unwrap();
        assert!(enclosing_stack(&config, &infra).is_some());
    }

    #[test]
    fn add_refuses_a_stack_inside_or_around_a_registered_stack() {
        let tmp = tree(&["outer/web", "outer/x/inner/db"]);
        let outer = tmp.path().join("outer");
        let inner = outer.join("x/inner");
        let mut config = config_with(&tmp, &[("outer", "outer")]);
        let err = add(&mut config, inner.to_str().unwrap(), None).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "{} is inside stack `outer` ({}); holo does not support a stack inside another stack",
                inner.display(),
                outer.display()
            )
        );
        assert_eq!(config.stacks().len(), 1);

        config.remove_stack("outer").unwrap();
        config.add_stack("inner", &inner).unwrap();
        let err = add(&mut config, outer.to_str().unwrap(), None).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "stack `inner` ({}) is inside {}; holo does not support a stack inside another stack",
                inner.display(),
                outer.display()
            )
        );
        assert_eq!(config.stacks().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn add_checks_nesting_through_a_link() {
        let tmp = tree(&["outer/web", "outer/x/inner/db"]);
        let outer = tmp.path().join("outer");
        let alias = tmp.path().join("alias");
        std::os::unix::fs::symlink(outer.join("x/inner"), &alias).unwrap();
        let mut config = config_with(&tmp, &[("outer", "outer")]);
        let err = add(&mut config, alias.to_str().unwrap(), None).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "{} is inside stack `outer` ({}); holo does not support a stack inside another stack",
                alias.display(),
                outer.display()
            )
        );
        assert_eq!(config.stacks().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn add_refuses_a_link_to_a_registered_stack() {
        let tmp = tree(&["media/web"]);
        let media = tmp.path().join("media");
        let mirror = tmp.path().join("mirror");
        std::os::unix::fs::symlink(&media, &mirror).unwrap();
        let mut config = config_with(&tmp, &[("media", "media")]);

        let err = add(&mut config, mirror.to_str().unwrap(), None).unwrap_err();

        assert_eq!(
            err.to_string(),
            format!(
                "{} is already registered as `media` ({})",
                mirror.display(),
                media.display()
            )
        );
        assert_eq!(
            config.stacks(),
            &BTreeMap::from([("media".to_owned(), media)])
        );
    }

    #[test]
    fn add_accepts_a_sibling_with_the_same_path_prefix() {
        let tmp = tree(&["srv/media/web", "srv/media2/db"]);
        let mut config = config_with(&tmp, &[("media", "srv/media")]);
        let sibling = tmp.path().join("srv/media2");
        add(&mut config, sibling.to_str().unwrap(), None).unwrap();
        assert_eq!(config.stacks().get("media2"), Some(&sibling));
    }

    #[test]
    fn create_around_a_registered_stack_does_not_blame_stacks_dir() {
        let tmp = tree(&[]);
        let home = tmp.path().join("stacks");
        let mut config = config_with(&tmp, &[("inner", "stacks/media/x/inner")]);
        config
            .set(holo_config::Key::StacksDir, home.to_str().unwrap())
            .unwrap();
        let err = create(&mut config, "media").unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "stack `inner` ({}) is inside {}; holo does not support a stack inside another stack",
                home.join("media/x/inner").display(),
                home.join("media").display()
            )
        );
    }

    #[test]
    fn create_refuses_a_stacks_dir_at_or_inside_a_registered_stack() {
        let tmp = tree(&["outer/web"]);
        let outer = tmp.path().join("outer");
        let mut config = config_with(&tmp, &[("outer", "outer")]);
        for home in [outer.clone(), outer.join("collections")] {
            config
                .set(holo_config::Key::StacksDir, home.to_str().unwrap())
                .unwrap();
            let inner = home.join("inner");
            let err = create(&mut config, "inner").unwrap_err();
            assert_eq!(
                err.to_string(),
                format!(
                    "{} is inside stack `outer` ({}); holo does not support a stack inside another stack; set stacks_dir to a folder outside that stack",
                    inner.display(),
                    outer.display()
                )
            );
            assert!(!inner.exists());
            assert_eq!(config.stacks().len(), 1);
        }
    }

    #[cfg(unix)]
    #[test]
    fn nesting_resolves_a_link_above_two_missing_folders() {
        let tmp = tree(&["outer/web"]);
        let outer = tmp.path().join("outer");
        let alias = tmp.path().join("alias");
        std::os::unix::fs::symlink(&outer, &alias).unwrap();
        let config = config_with(&tmp, &[("outer", "outer")]);

        assert!(matches!(
            stack_nesting(&alias.join("missing/inner"), config.stacks()).next(),
            Some(StackNesting::Outer { name: "outer", path }) if path == outer
        ));
    }

    #[cfg(unix)]
    #[test]
    fn nesting_resolves_a_link_above_a_missing_registered_stack() {
        let tmp = tree(&["outer/web"]);
        let outer = tmp.path().join("outer");
        let alias = tmp.path().join("alias");
        std::os::unix::fs::symlink(&outer, &alias).unwrap();
        let config = config_with(&tmp, &[("inner", "alias/missing/inner")]);

        assert!(matches!(
            stack_nesting(&outer, config.stacks()).next(),
            Some(StackNesting::Inner { name: "inner", path, resolved })
                if path == alias.join("missing/inner") && resolved == outer.join("missing/inner")
        ));
    }

    #[test]
    fn readable_services_needs_a_service_or_a_base_file() {
        let tmp = tree(&["s/web"]);
        assert_eq!(
            readable_services(&located(&tmp, "s")),
            Some(vec!["web".to_owned()])
        );
        fs::remove_dir_all(tmp.path().join("s/web")).unwrap();
        assert_eq!(readable_services(&located(&tmp, "s")), None);
        fs::write(tmp.path().join("s/compose.yml"), "services: {}\n").unwrap();
        assert_eq!(readable_services(&located(&tmp, "s")), Some(Vec::new()));
    }

    #[test]
    fn services_elsewhere_skips_this_stack_and_unreadable_ones() {
        let tmp = TempDir::new().unwrap();
        for service in ["here/web", "there/web", "there/db"] {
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
        let names = services_elsewhere(&config, Some(&tmp.path().join("here")));

        assert_eq!(
            names.into_iter().collect::<Vec<_>>(),
            [
                ("db".to_owned(), "there".to_owned()),
                ("web".to_owned(), "there".to_owned())
            ]
        );
    }

    #[test]
    fn root_dirs_ignores_non_utf8_files_and_hidden_dirs() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;

        let tmp = tree(&["a/web", "b/app"]);
        let b = tmp.path().join("b");
        fs::write(b.join(OsStr::from_bytes(b"notes-\xff.txt")), "ignore").unwrap();
        fs::create_dir(b.join(OsStr::from_bytes(b".hidden-\xff"))).unwrap();

        let mut config = Config::load_from(tmp.path().join("c.toml"), |_| None).unwrap();
        config.add_stack("a", &tmp.path().join("a")).unwrap();
        config.add_stack("b", &b).unwrap();
        let a = Stack::open(&tmp.path().join("a")).unwrap();

        let elsewhere = elsewhere_strict(&config, &a).unwrap();
        assert_eq!(elsewhere.get("app").map(String::as_str), Some("b"));

        // A visible non-UTF-8 directory still makes the stack unreadable strictly.
        fs::create_dir(b.join(OsStr::from_bytes(b"bad-\xff"))).unwrap();
        assert_eq!(elsewhere_strict(&config, &a), Err("b".to_owned()));
    }
}

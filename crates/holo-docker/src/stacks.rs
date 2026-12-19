//! `holo stack`: register Docker stacks so commands can target them by name.

use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use clap::{Args, Subcommand};
use holo_config::Config;
use holo_log::{done, note};
use tracing::warn;

use crate::registry::{self, NO_STACKS_DIR};
use crate::stack::{INFRA_STACK, MARKER, SERVICE_FILE, Stack, clean};
use crate::target;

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
        if name == INFRA_STACK {
            warn!(
                "`{name}` holds the host-wide services; while it is disabled, `holo docker up` \
                 does not start or update the tunnel, the proxy or autoheal"
            );
        }
    }
    Ok(())
}

/// `holo stack new`: creates and registers the stack `name`, and says how
/// to add a service.
fn new_stack(config: &mut Config, name: &str) -> Result<()> {
    let path = registry::create(config, name)?;
    done!(
        "created and registered stack `{name}` at {}",
        path.display()
    );
    note!("add a service with `holo docker new {name}/<service> --image <image>`");
    Ok(())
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
        registry::check_stack_nesting(&path, stacks, "")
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
    use std::collections::BTreeMap;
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
}

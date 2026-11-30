//! Stack layout: discovery of the stack root and its services.
//!
//! A stack root holds service directories under the groups `core/` and
//! `app/`, each with a `compose.yml`, and optionally a hand-written base
//! `compose.yml`. A regular `.disabled` file in a service directory excludes
//! that service, and a regular `compose.local.yml` overrides its
//! `compose.yml` on this host.

use std::fs::{self, DirEntry};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, bail};

/// A service group. Groups deploy in the order of [`Group::ALL`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Group {
    /// Infrastructure services, deployed first.
    Core,
    /// Application services.
    App,
}

impl Group {
    /// Every group, in deployment order.
    pub(crate) const ALL: [Self; 2] = [Self::Core, Self::App];

    /// Directory name of the group.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::App => "app",
        }
    }
}

/// Optional hand-written base file in the stack root.
pub(crate) const BASE_FILE: &str = "compose.yml";

/// Compose file of each service.
pub(crate) const SERVICE_FILE: &str = "compose.yml";

/// Optional per-service override, merged after [`SERVICE_FILE`].
pub(crate) const LOCAL_FILE: &str = "compose.local.yml";

const DISABLED_MARKER: &str = ".disabled";

/// A located stack root.
#[derive(Clone)]
pub(crate) struct Stack {
    root: PathBuf,
}

impl Stack {
    /// Uses `dir` when given. Otherwise searches upwards from `cwd` for a
    /// directory whose `core/` or `app/` holds at least one service, falling
    /// back to `cwd` itself when it has a base `compose.yml` (a stack with no
    /// services yet). Requiring a service keeps unrelated `core/` or `app/`
    /// directories, such as source folders, from being taken for a stack.
    pub(crate) fn locate(dir: Option<&Path>, cwd: &Path) -> Result<Self> {
        if let Some(dir) = dir {
            if !dir.is_dir() {
                bail!("{} is not a directory", dir.display());
            }
            return Ok(Self { root: dir.into() });
        }

        cwd.ancestors()
            .find(|candidate| has_services(candidate))
            .or_else(|| cwd.join(BASE_FILE).is_file().then_some(cwd))
            .map(|root| Self { root: root.into() })
            .with_context(|| {
                format!(
                    "no stack found in {} or its parents (expected core/<service>/compose.yml \
                     or app/<service>/compose.yml); use --dir",
                    cwd.display()
                )
            })
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// The stack root's directory name, as used for the Compose project.
    /// Names that are not UTF-8 are an error, so distinct stacks never share
    /// a name.
    ///
    /// The root keeps the path the user gave (see [`logical_cwd`]), so a
    /// symlinked stack is named after the link, as Compose names it. A root
    /// ending in `..` has no name of its own and is resolved first.
    pub(crate) fn name(&self) -> Result<String> {
        let resolved = self
            .root
            .canonicalize()
            .unwrap_or_else(|_| self.root.clone());
        let name = self
            .root
            .file_name()
            .or_else(|| resolved.file_name())
            .unwrap_or(resolved.as_os_str());
        name.to_str()
            .map(str::to_owned)
            .with_context(|| format!("stack directory name is not UTF-8: {}", self.root.display()))
    }

    /// Whether the stack has a hand-written base `compose.yml`.
    pub(crate) fn has_base_file(&self) -> bool {
        self.root.join(BASE_FILE).is_file()
    }

    /// Whether the root has a `core/` or `app/` directory, following links.
    /// A new stack has them before it has any service.
    pub(crate) fn has_group_dir(&self) -> bool {
        Group::ALL
            .iter()
            .any(|group| self.root.join(group.as_str()).is_dir())
    }

    /// Whether the root is a stack: it has a group directory, which every
    /// service lives in, or a base `compose.yml`. An empty directory, such
    /// as a mount point whose mount is not up, is not.
    pub(crate) fn is_stack(&self) -> bool {
        self.has_group_dir() || self.has_base_file()
    }

    /// All services: `core` before `app`, each sorted by the byte order of
    /// their Compose path.
    pub(crate) fn services(&self) -> Result<Vec<Service>> {
        self.services_with(Lookup::Lenient)
    }

    /// Like [`Stack::services`], but an entry that can't be checked for a
    /// `compose.yml`, such as a directory holo may not enter, is an error
    /// rather than skipped.
    pub(crate) fn services_strictly(&self) -> Result<Vec<Service>> {
        self.services_with(Lookup::Strict)
    }

    fn services_with(&self, lookup: Lookup) -> Result<Vec<Service>> {
        let mut services = Vec::new();
        for group in Group::ALL {
            let mut found = self.group_services(group, lookup)?;
            found.sort_by_cached_key(Service::compose_path);
            services.extend(found);
        }
        Ok(services)
    }

    /// The services named `name`, in `group` when given.
    pub(crate) fn matching(&self, name: &str, group: Option<Group>) -> Result<Vec<Service>> {
        Ok(self
            .services()?
            .into_iter()
            .filter(|service| service.name == name && group.is_none_or(|g| service.group == g))
            .collect())
    }

    fn group_services(&self, group: Group, lookup: Lookup) -> Result<Vec<Service>> {
        let group_dir = self.root.join(group.as_str());
        let read_error = || format!("failed to read {}", group_dir.display());

        let entries = match fs::read_dir(&group_dir) {
            Ok(entries) => entries,
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return Ok(Vec::new());
            }
            Err(err) => return Err(err).with_context(read_error),
        };

        let mut services = Vec::new();
        for entry in entries {
            let entry = entry.with_context(read_error)?;
            if let Some(service) = Service::from_entry(group, &entry, lookup)? {
                services.push(service);
            }
        }
        Ok(services)
    }
}

/// A lowercase DNS label: 1 to 63 lowercase letters, digits and `-`,
/// starting and ending with a letter or digit, so `<name>.internal` and
/// `<name>.<domain>` are valid hostnames.
pub(crate) fn is_dns_label(name: &str) -> bool {
    let alphanumeric = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    (1..=63).contains(&name.len())
        && name.starts_with(alphanumeric)
        && name.ends_with(alphanumeric)
        && name.chars().all(|c| alphanumeric(c) || c == '-')
}

/// The current directory as the shell sees it: `$PWD` when it points at the
/// real current directory (keeping symlinks, as Compose does), otherwise the
/// resolved path.
pub(crate) fn logical_cwd() -> Result<PathBuf> {
    let real = std::env::current_dir().context("failed to read the current directory")?;
    let logical = std::env::var_os("PWD")
        .map(PathBuf::from)
        .filter(|pwd| pwd.is_absolute() && same_dir(pwd, &real));
    Ok(logical.unwrap_or(real))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// `path` without `.` and `..`, keeping symlinked names where that is safe:
/// the textual form is used only when it is the same directory as `path`
/// (as a shell's `cd` would resolve it); otherwise the fully resolved path.
pub(crate) fn clean(path: &Path) -> PathBuf {
    let lexical = normalize(path);
    if same_dir(&lexical, path) {
        lexical
    } else {
        path.canonicalize().unwrap_or(lexical)
    }
}

/// Resolves `.` and `..` by path text.
fn normalize(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normal.pop();
            }
            other => normal.push(other),
        }
    }
    normal
}

fn has_services(dir: &Path) -> bool {
    let candidate = Stack { root: dir.into() };
    candidate
        .services()
        .is_ok_and(|services| !services.is_empty())
}

/// How service discovery treats an entry it can't check.
#[derive(Clone, Copy)]
enum Lookup {
    /// Skips it, as deployment always has.
    Lenient,
    /// Fails, so `holo update` never misses a service it couldn't check.
    Strict,
}

impl Lookup {
    /// Whether `path` exists. A path below a file doesn't.
    fn exists(self, path: &Path) -> Result<bool> {
        match self {
            Self::Lenient => Ok(path.exists()),
            Self::Strict => match fs::exists(path) {
                Err(err) if err.kind() == ErrorKind::NotADirectory => Ok(false),
                result => result.with_context(|| format!("cannot read {}", path.display())),
            },
        }
    }
}

/// A service directory with a `compose.yml`.
pub(crate) struct Service {
    group: Group,
    name: String,
    dir: PathBuf,
    /// Whether a regular `compose.local.yml` was found when the service was
    /// discovered, so everything that uses it sees the same answer.
    local: bool,
}

impl Service {
    /// A service for a group directory entry, or `None` for hidden entries
    /// and entries without a `compose.yml`.
    fn from_entry(group: Group, entry: &DirEntry, lookup: Lookup) -> Result<Option<Self>> {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            bail!(
                "service directory name is not UTF-8: {}",
                entry.path().display()
            );
        };

        let dir = entry.path();
        if name.starts_with('.') || !lookup.exists(&dir.join(SERVICE_FILE))? {
            return Ok(None);
        }

        let local = dir.join(LOCAL_FILE).is_file();
        Ok(Some(Self {
            group,
            name: name.to_owned(),
            dir,
            local,
        }))
    }

    /// The service directory.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// The service directory's name.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// `group/name`.
    pub(crate) fn id(&self) -> String {
        format!("{}/{}", self.group.as_str(), self.name)
    }

    /// Compose file path relative to the stack root.
    pub(crate) fn compose_path(&self) -> String {
        format!("{}/{SERVICE_FILE}", self.id())
    }

    /// Path of the service's local override relative to the stack root, when
    /// it is a regular file or a symlink to one.
    pub(crate) fn local_path(&self) -> Option<String> {
        self.local.then(|| format!("{}/{LOCAL_FILE}", self.id()))
    }

    pub(crate) fn is_enabled(&self) -> bool {
        !self.marker().is_file()
    }

    /// Creates or removes the `.disabled` marker. Returns whether anything changed.
    pub(crate) fn set_enabled(&self, enabled: bool) -> Result<bool> {
        if self.is_enabled() == enabled {
            return Ok(false);
        }
        let marker = self.marker();
        let result = if enabled {
            fs::remove_file(&marker)
        } else {
            fs::write(&marker, "")
        };
        result.with_context(|| format!("failed to update {}", marker.display()))?;
        Ok(true)
    }

    fn marker(&self) -> PathBuf {
        self.dir.join(DISABLED_MARKER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn stack(services: &[&str]) -> TempDir {
        let tmp = TempDir::new().unwrap();
        for service in services {
            let dir = tmp.path().join(service);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(SERVICE_FILE), "services: {}\n").unwrap();
        }
        tmp
    }

    fn ids(stack: &Stack) -> Vec<String> {
        stack.services().unwrap().iter().map(Service::id).collect()
    }

    #[test]
    fn orders_core_before_app_and_sorts_by_path_bytes() {
        let tmp = stack(&["app/b", "app/a", "core/z", "core/a-b", "core/a"]);
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();
        // "a-b/" sorts before "a/" because '-' (0x2d) < '/' (0x2f).
        assert_eq!(
            ids(&stack),
            ["core/a-b", "core/a", "core/z", "app/a", "app/b"]
        );
    }

    #[test]
    fn skips_hidden_dirs_and_dirs_without_compose_file() {
        let tmp = stack(&["core/.hidden", "core/real"]);
        fs::create_dir_all(tmp.path().join("core/empty")).unwrap();
        fs::write(tmp.path().join("core/file"), "").unwrap();
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();
        assert_eq!(ids(&stack), ["core/real"]);
    }

    #[test]
    fn missing_groups_are_empty() {
        let tmp = stack(&["app/only"]);
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();
        assert_eq!(ids(&stack), ["app/only"]);
    }

    #[test]
    fn locate_searches_upwards_past_service_dirs() {
        let tmp = stack(&["core/svc"]);
        let cwd = tmp.path().join("core/svc");
        let stack = Stack::locate(None, &cwd).unwrap();
        assert_eq!(stack.root(), tmp.path());
    }

    #[test]
    fn locate_needs_no_base_file() {
        let tmp = stack(&["app/svc"]);
        let stack = Stack::locate(None, tmp.path()).unwrap();
        assert_eq!(stack.root(), tmp.path());
        assert!(!stack.has_base_file());
    }

    #[test]
    fn locate_falls_back_to_a_cwd_with_only_a_base_file() {
        let tmp = stack(&[]);
        fs::write(tmp.path().join(BASE_FILE), "services: {}\n").unwrap();
        let stack = Stack::locate(None, tmp.path()).unwrap();
        assert!(stack.has_base_file());
        assert_eq!(stack.root(), tmp.path());
        assert!(stack.services().unwrap().is_empty());
    }

    #[test]
    fn locate_ignores_group_dirs_without_services() {
        let tmp = stack(&["core/worker"]);
        let src = tmp.path().join("core/worker/src");
        fs::create_dir_all(src.join("app/handlers")).unwrap();
        let stack = Stack::locate(None, &src).unwrap();
        assert_eq!(stack.root(), tmp.path());
    }

    #[test]
    fn locate_prefers_a_base_file_stack_over_an_ancestor_without_services() {
        let tmp = stack(&[]);
        fs::create_dir_all(tmp.path().join("core")).unwrap();
        let bare = tmp.path().join("stacks/bare");
        fs::create_dir_all(&bare).unwrap();
        fs::write(bare.join(BASE_FILE), "services: {}\n").unwrap();
        assert_eq!(Stack::locate(None, &bare).unwrap().root(), bare);
    }

    #[test]
    fn locate_rejects_a_dir_flag_that_is_not_a_directory() {
        let tmp = stack(&[]);
        let file = tmp.path().join("file");
        fs::write(&file, "").unwrap();
        assert!(Stack::locate(Some(&file), tmp.path()).is_err());
    }

    #[test]
    fn name_comes_from_the_root_as_given() {
        let tmp = stack(&["app/svc"]);
        let named = |root: PathBuf| Stack { root }.name().unwrap();
        let dir_name = tmp.path().file_name().unwrap().to_str().unwrap().to_owned();

        assert_eq!(named(tmp.path().join(".")), dir_name);
        assert_eq!(
            named(PathBuf::from(format!("{}/", tmp.path().display()))),
            dir_name
        );
        assert_eq!(named(tmp.path().join("app/..")), dir_name);
    }

    #[cfg(unix)]
    #[test]
    fn name_keeps_a_symlinked_stack_name() {
        let tmp = stack(&["app/svc"]);
        let link = tmp.path().join("prod");
        std::os::unix::fs::symlink(tmp.path(), &link).unwrap();
        let stack = Stack::locate(Some(&link), tmp.path()).unwrap();
        assert_eq!(stack.name().unwrap(), "prod");
    }

    #[test]
    fn normalize_resolves_dots_by_text() {
        assert_eq!(
            normalize(Path::new("/srv/stacks/a/../b/./")),
            PathBuf::from("/srv/stacks/b")
        );
        assert_eq!(normalize(Path::new("/../srv")), PathBuf::from("/srv"));
    }

    #[cfg(unix)]
    #[test]
    fn clean_follows_the_filesystem_when_dot_dot_crosses_a_symlink() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir_all(tmp.path().join("physical/child")).unwrap();
        fs::create_dir_all(tmp.path().join("physical/target")).unwrap();
        fs::create_dir_all(tmp.path().join("target")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("physical/child"), tmp.path().join("alias"))
            .unwrap();
        let real = tmp.path().canonicalize().unwrap();

        // alias/.. is physical/, not the directory holding `alias`.
        assert_eq!(
            clean(&tmp.path().join("alias/../target")),
            real.join("physical/target")
        );
        assert_eq!(
            clean(&tmp.path().join("./target/")),
            tmp.path().join("target")
        );
    }

    #[test]
    fn locate_fails_outside_a_stack() {
        let tmp = TempDir::new().unwrap();
        assert!(Stack::locate(None, tmp.path()).is_err());
        assert!(Stack::locate(Some(&tmp.path().join("missing")), tmp.path()).is_err());
    }

    /// The one service named `name` in `stack`.
    fn one(stack: &Stack, name: &str) -> Service {
        let mut found = stack.matching(name, None).unwrap();
        assert_eq!(found.len(), 1, "{name}");
        found.remove(0)
    }

    #[test]
    fn matching_finds_every_service_of_a_name_or_only_its_group() {
        let tmp = stack(&["core/redis", "core/db", "app/db"]);
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();
        let ids = |name: &str, group: Option<Group>| -> Vec<String> {
            let found = stack.matching(name, group).unwrap();
            found.iter().map(Service::id).collect()
        };
        assert_eq!(ids("redis", None), ["core/redis"]);
        assert_eq!(ids("db", None), ["core/db", "app/db"]);
        assert_eq!(ids("db", Some(Group::App)), ["app/db"]);
        assert_eq!(ids("redis", Some(Group::App)), Vec::<String>::new());
        assert_eq!(ids("nope", None), Vec::<String>::new());
    }

    #[test]
    fn set_enabled_toggles_marker() {
        let tmp = stack(&["app/plex"]);
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();
        let plex = one(&stack, "plex");
        assert!(plex.is_enabled());
        assert!(plex.set_enabled(false).unwrap());
        assert!(!plex.is_enabled());
        assert!(!plex.set_enabled(false).unwrap());
        assert!(plex.set_enabled(true).unwrap());
        assert!(plex.is_enabled());
    }

    #[test]
    fn only_a_regular_local_file_overrides() {
        let tmp = stack(&["app/web", "app/plain", "app/odd"]);
        fs::write(tmp.path().join("app/web").join(LOCAL_FILE), "").unwrap();
        fs::create_dir(tmp.path().join("app/odd").join(LOCAL_FILE)).unwrap();
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();
        let local = |name: &str| one(&stack, name).local_path();

        assert_eq!(local("web").as_deref(), Some("app/web/compose.local.yml"));
        assert_eq!(local("plain"), None);
        assert_eq!(local("odd"), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_local_file_overrides_like_its_target() {
        let tmp = stack(&["app/web", "app/dangling"]);
        fs::write(tmp.path().join("web.local.yml"), "").unwrap();
        let link = |service: &str, target: &str| {
            let path = tmp.path().join(service).join(LOCAL_FILE);
            std::os::unix::fs::symlink(tmp.path().join(target), path).unwrap();
        };
        link("app/web", "web.local.yml");
        link("app/dangling", "missing.yml");
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();

        assert!(one(&stack, "web").local_path().is_some());
        assert_eq!(one(&stack, "dangling").local_path(), None);
    }

    #[test]
    fn dns_labels() {
        for name in ["web", "a", "web-1", "0x", &"a".repeat(63)] {
            assert!(is_dns_label(name), "{name}");
        }
        for name in ["", "web_ui", "-web", "web-", "Web", "a.b", &"a".repeat(64)] {
            assert!(!is_dns_label(name), "{name}");
        }
    }

    #[test]
    fn only_a_regular_file_disables() {
        let tmp = stack(&["app/plex"]);
        fs::create_dir(tmp.path().join("app/plex/.disabled")).unwrap();
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();
        assert!(one(&stack, "plex").is_enabled());
    }
}

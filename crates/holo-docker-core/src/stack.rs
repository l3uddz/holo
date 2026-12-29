//! Stack layout: the stack root and its services.
//!
//! A stack root holds one directory per service, each with a `compose.yml`,
//! and optionally a hand-written base `compose.yml`. A regular `.disabled`
//! file in a service directory excludes that service, and a regular
//! `compose.local.yml` overrides its `compose.yml` on this host. The empty
//! file `.holo-stack` marks the root as a stack while it has no service,
//! and a regular `.disabled` file in the root disables the whole stack.

use std::fs::{self, DirEntry};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};

/// Fixed stack name holding host-wide infrastructure services.
pub const INFRA_STACK: &str = "infra";

/// Optional hand-written base file in the stack root.
pub const BASE_FILE: &str = "compose.yml";

/// Compose file of each service.
pub const SERVICE_FILE: &str = "compose.yml";

/// Optional per-service override, merged after [`SERVICE_FILE`].
pub const LOCAL_FILE: &str = "compose.local.yml";

/// Empty file that marks a directory as a stack, also with no service, so
/// that an empty stack differs from an empty mount point.
pub const MARKER: &str = ".holo-stack";

/// The folders that held the services before the flat layout. A service
/// may not take these names, so a half-made one never looks like them.
pub const OLD_GROUPS: [&str; 2] = ["core", "app"];

/// The folder a filesystem keeps in its root, which only root may enter.
const LOST_FOUND: &str = "lost+found";

/// A regular file of this name disables a service in its directory, or a
/// whole stack in its root.
pub const DISABLED_MARKER: &str = ".disabled";

/// A visible stack entry whose own symlink or required `compose.yml` symlink
/// points to a missing target.
#[derive(Debug, PartialEq, Eq)]
pub enum DanglingEntry {
    /// The service directory entry itself is a dangling symlink.
    Dir(PathBuf),
    /// The directory exists, and its required `compose.yml` is a dangling symlink.
    Compose {
        /// Service directory path.
        dir: PathBuf,
        /// Dangling `compose.yml` symlink path.
        file: PathBuf,
    },
}

impl DanglingEntry {
    fn dir(&self) -> &Path {
        match self {
            Self::Dir(path) | Self::Compose { dir: path, .. } => path,
        }
    }
}

/// A located stack root.
#[derive(Clone)]
pub struct Stack {
    root: PathBuf,
}

impl Stack {
    /// Opens the registered stack `name` at `root`, which must be a stack:
    /// a folder with no service, no `compose.yml` and no `.holo-stack` may
    /// be the empty mount point of a filesystem that is not mounted.
    ///
    /// # Errors
    ///
    /// Fails if `root` is not a directory, uses the old layout, or is not a stack.
    pub fn open_registered(name: &str, root: &Path) -> Result<Self> {
        let stack = Self::open(root)?;
        ensure!(
            stack.is_stack(),
            "stack {name} at {} is not a stack: it has no service, no compose.yml and no .holo-stack; if it is on another filesystem, mount it, or run holo stack rm {name}",
            root.display()
        );
        Ok(stack)
    }

    /// Opens the stack directory at `root`, validating its flat layout.
    ///
    /// # Errors
    ///
    /// Fails if `root` is not a directory or uses the old `core/`/`app/` layout.
    pub fn open(root: &Path) -> Result<Self> {
        if !root.is_dir() {
            bail!("{} is not a directory", root.display());
        }
        check_layout(root)?;
        Ok(Self { root: root.into() })
    }

    /// Path to the stack root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The stack root's directory name, as used for the Compose project.
    /// Names that are not UTF-8 are an error, so distinct stacks never share
    /// a name.
    ///
    /// The root keeps the registered path, so a symlinked stack is named
    /// after the link, as Compose names it. A root ending in `..` has no
    /// name of its own and is resolved first.
    ///
    /// # Errors
    ///
    /// Fails if the directory name is not valid UTF-8.
    pub fn name(&self) -> Result<String> {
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
    #[must_use]
    pub fn has_base_file(&self) -> bool {
        self.root.join(BASE_FILE).is_file()
    }

    /// Whether the root holds the [`MARKER`] file.
    #[must_use]
    pub fn has_marker(&self) -> bool {
        self.root.join(MARKER).is_file()
    }

    /// Whether the root is a stack: it has the marker, a base `compose.yml`
    /// or a service. An empty directory, such as a mount point whose mount
    /// is not up, is not.
    #[must_use]
    pub fn is_stack(&self) -> bool {
        self.has_marker()
            || self.has_base_file()
            || self.services().is_ok_and(|services| !services.is_empty())
    }

    /// Writes the [`MARKER`] file when it is missing. Returns whether it
    /// wrote one.
    ///
    /// # Errors
    ///
    /// Fails if creating the marker file fails.
    pub fn mark(&self) -> Result<bool> {
        let marker = self.root.join(MARKER);
        if marker.is_file() {
            return Ok(false);
        }
        fs::write(&marker, "").with_context(|| format!("failed to create {}", marker.display()))?;
        Ok(true)
    }

    /// Creates or removes the root's [`DISABLED_MARKER`]. Returns whether
    /// anything changed.
    ///
    /// # Errors
    ///
    /// Fails if creating or removing `.disabled` fails.
    pub fn set_enabled(&self, enabled: bool) -> Result<bool> {
        set_marker(&self.root.join(DISABLED_MARKER), enabled)
    }

    /// All services, sorted by the byte order of their Compose path.
    ///
    /// # Errors
    ///
    /// Fails if reading the stack root fails or a service directory name is not UTF-8.
    pub fn services(&self) -> Result<Vec<Service>> {
        self.services_with(Lookup::Lenient)
    }

    /// Like [`Stack::services`], but an entry that can't be checked for a
    /// `compose.yml`, such as a directory holo may not enter, is an error
    /// rather than skipped.
    ///
    /// # Errors
    ///
    /// Fails if reading the stack root or inspecting any entry fails.
    pub fn services_strictly(&self) -> Result<Vec<Service>> {
        self.services_with(Lookup::Strict)
    }

    /// Like [`Stack::services_strictly`], with an error that says what to do.
    ///
    /// # Errors
    ///
    /// Fails if reading the stack root or inspecting any entry fails.
    pub fn services_checked(&self) -> Result<Vec<Service>> {
        self.services_strictly().with_context(|| {
            format!(
                "cannot check the services of stack folder {}; make every folder in it \
                 readable for holo, or move the folder out of the stack",
                self.root.display()
            )
        })
    }

    /// A missing target looks like a removed service to Compose. Only
    /// deployment must reject it: links out of a staged restore can dangle.
    ///
    /// # Errors
    ///
    /// Fails if any service cannot be inspected or a visible entry or enabled
    /// service's `compose.yml` is a dangling symlink.
    pub fn deployment_services(&self) -> Result<Vec<Service>> {
        let services = self.services_checked()?;
        for entry in self.dangling_entries()? {
            match entry {
                DanglingEntry::Dir(path) => {
                    return Err(holo_config::dangling_link_error(&path, "check it"));
                }
                DanglingEntry::Compose { dir, file } => {
                    if !dir.join(DISABLED_MARKER).is_file() {
                        return Err(holo_config::dangling_link_error(&file, "check it"));
                    }
                }
            }
        }
        Ok(services)
    }

    /// Finds the first visible entry or service Compose/override file that is a
    /// link to a missing target.
    ///
    /// # Errors
    ///
    /// Fails if reading or inspecting entries in the stack root fails.
    pub fn dangling_link(&self) -> Result<Option<PathBuf>> {
        let read_error = || format!("failed to read {}", self.root.display());
        for entry in fs::read_dir(&self.root).with_context(read_error)? {
            let entry = entry.with_context(read_error)?;
            if entry.file_name().to_str().is_some_and(is_skipped) {
                continue;
            }
            let path = entry.path();
            let kind = entry
                .file_type()
                .with_context(|| format!("cannot read {}", path.display()))?;
            if kind.is_symlink() && !Lookup::Strict.exists(&path)? {
                return Ok(Some(path));
            }
            for file in [SERVICE_FILE, LOCAL_FILE] {
                let file = path.join(file);
                if is_dangling_link(&file)? {
                    return Ok(Some(file));
                }
            }
        }
        Ok(None)
    }

    /// Visible root entries that are, or whose `compose.yml` is, a link to a
    /// missing target, preserving non-UTF-8 paths.
    ///
    /// # Errors
    ///
    /// Fails if reading or inspecting entries in the stack root fails.
    pub fn dangling_entries(&self) -> Result<Vec<DanglingEntry>> {
        let read_error = || format!("failed to read {}", self.root.display());
        let mut entries = Vec::new();
        for entry in fs::read_dir(&self.root).with_context(read_error)? {
            let entry = entry.with_context(read_error)?;
            if entry.file_name().to_str().is_some_and(is_skipped) {
                continue;
            }
            let path = entry.path();
            let kind = entry
                .file_type()
                .with_context(|| format!("cannot read {}", path.display()))?;
            if kind.is_symlink() && !Lookup::Strict.exists(&path)? {
                entries.push(DanglingEntry::Dir(path));
                continue;
            }
            let file = path.join(SERVICE_FILE);
            if is_dangling_link(&file)? {
                entries.push(DanglingEntry::Compose { dir: path, file });
            }
        }
        entries.sort_by(|a, b| a.dir().as_os_str().cmp(b.dir().as_os_str()));
        Ok(entries)
    }

    /// The UTF-8 names of visible root entries from [`Self::dangling_entries`].
    /// In a copy of a stack, such as one a restore unpacked, a relative link
    /// that points outside the stack misses its target although the stack has
    /// that service.
    ///
    /// # Errors
    ///
    /// Fails if inspecting entries in the stack root fails.
    pub fn linked_service_names(&self) -> Result<Vec<String>> {
        let mut names: Vec<String> = self
            .dangling_entries()?
            .into_iter()
            .filter_map(|entry| entry.dir().file_name()?.to_str().map(str::to_owned))
            .collect();
        names.sort();
        Ok(names)
    }

    fn services_with(&self, lookup: Lookup) -> Result<Vec<Service>> {
        let read_error = || format!("failed to read {}", self.root.display());
        let mut services = Vec::new();
        for entry in fs::read_dir(&self.root).with_context(read_error)? {
            let entry = entry.with_context(read_error)?;
            if let Some(service) = Service::from_entry(&entry, lookup)? {
                services.push(service);
            }
        }
        services.sort_by_cached_key(Service::compose_path);
        Ok(services)
    }

    /// The services named `name`: none or one.
    ///
    /// # Errors
    ///
    /// Fails if reading the stack's services fails.
    pub fn matching(&self, name: &str) -> Result<Vec<Service>> {
        Ok(self
            .services()?
            .into_iter()
            .filter(|service| service.name == name)
            .collect())
    }
}

fn is_dangling_link(path: &Path) -> Result<bool> {
    classify_dangling(path, fs::symlink_metadata(path), || {
        Lookup::Strict.exists(path)
    })
}

fn classify_dangling(
    path: &Path,
    meta: std::io::Result<fs::Metadata>,
    target_exists: impl FnOnce() -> Result<bool>,
) -> Result<bool> {
    match meta {
        Ok(metadata) if metadata.is_symlink() => Ok(!target_exists()?),
        Ok(_) => Ok(false),
        Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(false)
        }
        Err(err) => Err(err).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// Refuses the layout of older holo versions: a `core` or `app` folder in
/// the root that is no service of its own.
fn check_layout(root: &Path) -> Result<()> {
    let old = OLD_GROUPS.iter().any(|group| {
        let dir = root.join(group);
        // A `compose.yml` link is the folder's own also when its target is
        // missing, as in a stack copy that a restore unpacked.
        let file = dir.join(SERVICE_FILE);
        dir.is_dir() && !file.exists() && !file.is_symlink()
    });
    if old {
        bail!(
            "{root} uses the old core/ and app/ folders; move each service folder in them up one \
             level into {root}, then remove core/ and app/",
            root = root.display()
        );
    }
    Ok(())
}

/// Whether a root entry named `name` is skipped: hidden entries and the
/// filesystem's `lost+found`.
#[must_use]
pub fn is_skipped(name: &str) -> bool {
    name.starts_with('.') || name == LOST_FOUND
}

/// A lowercase DNS label: 1 to 63 lowercase letters, digits and `-`,
/// starting and ending with a letter or digit, so `<name>.internal` and
/// `<name>.<domain>` are valid hostnames.
#[must_use]
pub fn is_dns_label(name: &str) -> bool {
    let alphanumeric = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    (1..=63).contains(&name.len())
        && name.starts_with(alphanumeric)
        && name.ends_with(alphanumeric)
        && name.chars().all(|c| alphanumeric(c) || c == '-')
}

/// Compose service names: `[a-zA-Z0-9][a-zA-Z0-9_.-]*`.
#[must_use]
pub fn is_compose_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Validates a `--compose-service` argument.
///
/// # Errors
///
/// Fails if `name` is not a valid Compose service name.
pub fn check_compose_name(name: &str) -> Result<()> {
    ensure!(
        is_compose_name(name),
        "--compose-service needs a Compose service name: start with a letter or digit, \
         then use letters, digits, '_', '.' and '-'"
    );
    Ok(())
}

fn same_dir(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// `path` without `.` and `..`, keeping symlinked names where that is safe:
/// the textual form is used only when it is the same directory as `path`
/// (as a shell's `cd` would resolve it); otherwise the fully resolved path.
#[must_use]
pub fn clean(path: &Path) -> PathBuf {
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
pub struct Service {
    name: String,
    dir: PathBuf,
    /// Whether a regular `compose.local.yml` was found when the service was
    /// discovered, so everything that uses it sees the same answer.
    local: bool,
}

impl Service {
    /// A service for a root entry, or `None` for skipped entries, files and
    /// directories without a `compose.yml`.
    fn from_entry(entry: &DirEntry, lookup: Lookup) -> Result<Option<Self>> {
        let dir = entry.path();
        let file_name = entry.file_name();
        let name = file_name.to_str();
        if name.is_some_and(is_skipped) || !lookup.exists(&dir.join(SERVICE_FILE))? {
            return Ok(None);
        }
        let Some(name) = name else {
            bail!("service directory name is not UTF-8: {}", dir.display());
        };

        let local = dir.join(LOCAL_FILE).is_file();
        Ok(Some(Self {
            name: name.to_owned(),
            dir,
            local,
        }))
    }

    /// The service directory.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The service directory's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The service's id within its stack: its name.
    #[must_use]
    pub fn id(&self) -> String {
        self.name.clone()
    }

    /// Compose file path relative to the stack root.
    #[must_use]
    pub fn compose_path(&self) -> String {
        format!("{}/{SERVICE_FILE}", self.name)
    }

    /// Path of the service's local override relative to the stack root, when
    /// it is a regular file or a symlink to one.
    #[must_use]
    pub fn local_path(&self) -> Option<String> {
        self.local.then(|| format!("{}/{LOCAL_FILE}", self.name))
    }

    /// Whether the service directory holds no regular `.disabled` marker.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        !self.marker().is_file()
    }

    /// Creates or removes the `.disabled` marker. Returns whether anything changed.
    ///
    /// # Errors
    ///
    /// Fails if creating or removing `.disabled` fails.
    pub fn set_enabled(&self, enabled: bool) -> Result<bool> {
        set_marker(&self.marker(), enabled)
    }

    fn marker(&self) -> PathBuf {
        self.dir.join(DISABLED_MARKER)
    }
}

/// Removes the disabled `marker` to enable, or writes it empty to disable.
/// Returns whether anything changed.
fn set_marker(marker: &Path, enabled: bool) -> Result<bool> {
    if marker.is_file() != enabled {
        return Ok(false);
    }
    let result = if enabled {
        fs::remove_file(marker)
    } else {
        fs::write(marker, "")
    };
    result.with_context(|| format!("failed to update {}", marker.display()))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linked_services_are_entries_whose_link_misses_its_target() {
        let root = TempDir::new().unwrap();
        let dir = root.path();
        fs::create_dir(dir.join("beta")).unwrap();
        std::os::unix::fs::symlink("../../shared/beta.yml", dir.join("beta/compose.yml")).unwrap();
        std::os::unix::fs::symlink("../missing", dir.join("gamma")).unwrap();
        fs::create_dir(dir.join("delta")).unwrap();
        fs::write(dir.join("delta/compose.yml"), "services: {}\n").unwrap();
        std::os::unix::fs::symlink("missing.yml", dir.join("delta/compose.local.yml")).unwrap();
        std::os::unix::fs::symlink("missing", dir.join(".hidden")).unwrap();
        std::os::unix::fs::symlink("delta", dir.join("epsilon")).unwrap();
        let stack = Stack {
            root: dir.to_path_buf(),
        };
        assert_eq!(
            stack.dangling_entries().unwrap(),
            vec![
                DanglingEntry::Compose {
                    dir: dir.join("beta"),
                    file: dir.join("beta/compose.yml"),
                },
                DanglingEntry::Dir(dir.join("gamma")),
            ]
        );
        assert_eq!(stack.linked_service_names().unwrap(), ["beta", "gamma"]);
    }

    #[cfg(unix)]
    #[test]
    fn deployment_refuses_dangling_service_directory_links_including_non_utf8() {
        use std::os::unix::ffi::OsStrExt as _;

        let tmp = stack(&["alpha"]);
        let root = tmp.path();
        let broken_dir = root.join("beta");
        std::os::unix::fs::symlink("../missing", &broken_dir).unwrap();
        let err = Stack::open(root)
            .unwrap()
            .deployment_services()
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("beta is a link to a missing target"), "{err}");

        fs::remove_file(&broken_dir).unwrap();
        let non_utf8 = root.join(std::ffi::OsStr::from_bytes(b"broken-\xff"));
        std::os::unix::fs::symlink("../missing", &non_utf8).unwrap();
        let err = Stack::open(root)
            .unwrap()
            .deployment_services()
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("is a link to a missing target"), "{err}");
    }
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

    #[cfg(unix)]
    #[test]
    fn finds_a_dangling_service_file() {
        let tmp = stack(&["regular", "linked"]);
        let root = tmp.path();
        let target = root.join("regular").join(SERVICE_FILE);
        let link = root.join("linked").join(SERVICE_FILE);
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let stack = Stack::open(root).unwrap();
        assert_eq!(stack.dangling_link().unwrap(), None);

        fs::remove_file(target).unwrap();
        assert_eq!(stack.dangling_link().unwrap(), Some(link));
    }

    #[cfg(unix)]
    #[test]
    fn deployment_allows_removed_services_and_dangling_optional_overrides() {
        let tmp = stack(&["removed", "enabled"]);
        let root = tmp.path();
        fs::remove_file(root.join("removed/compose.yml")).unwrap();
        std::os::unix::fs::symlink("missing", root.join("enabled/compose.local.yml")).unwrap();
        let services = Stack::open(root).unwrap().deployment_services().unwrap();
        assert_eq!(services.len(), 1);
        assert_eq!(services[0].name(), "enabled");
        assert_eq!(services[0].local_path(), None);
    }

    #[cfg(unix)]
    #[test]
    fn finds_only_the_visible_root_link_when_its_target_is_missing() {
        let tmp = stack(&["regular"]);
        let root = tmp.path();
        let link = root.join("linked");
        std::os::unix::fs::symlink("gone", root.join(".hidden")).unwrap();
        std::os::unix::fs::symlink("regular", &link).unwrap();
        let stack = Stack::open(root).unwrap();
        assert_eq!(stack.dangling_link().unwrap(), None);

        fs::rename(root.join("regular"), root.join("moved")).unwrap();
        assert_eq!(stack.dangling_link().unwrap(), Some(link));
    }

    #[test]
    fn sorts_services_by_path_bytes() {
        let tmp = stack(&["b", "a", "z", "a-b"]);
        let stack = Stack::open(tmp.path()).unwrap();
        // "a-b/" sorts before "a/" because '-' (0x2d) < '/' (0x2f).
        assert_eq!(ids(&stack), ["a-b", "a", "b", "z"]);
    }

    #[test]
    fn skips_hidden_dirs_files_and_dirs_without_compose_file() {
        let tmp = stack(&[".hidden", "real", "lost+found"]);
        fs::create_dir_all(tmp.path().join("empty")).unwrap();
        fs::write(tmp.path().join(BASE_FILE), "").unwrap();
        fs::write(tmp.path().join(MARKER), "").unwrap();
        let stack = Stack::open(tmp.path()).unwrap();
        assert_eq!(ids(&stack), ["real"]);
    }

    #[cfg(unix)]
    #[test]
    fn skips_a_non_utf8_file_in_the_stack_root() {
        use std::os::unix::ffi::OsStrExt as _;
        let tmp = stack(&["web"]);
        let name = std::ffi::OsStr::from_bytes(b"notes-\xff");
        fs::write(tmp.path().join(name), "").unwrap();

        let stack = Stack::open(tmp.path()).unwrap();
        assert_eq!(ids(&stack), ["web"]);
        let strict = stack.services_strictly().unwrap();
        assert_eq!(
            strict.iter().map(Service::name).collect::<Vec<_>>(),
            ["web"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_a_non_utf8_service_directory() {
        use std::os::unix::ffi::OsStrExt as _;
        let tmp = stack(&[]);
        let name = std::ffi::OsStr::from_bytes(b"web-\xff");
        let dir = tmp.path().join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(SERVICE_FILE), "services: {}\n").unwrap();

        let stack = Stack::open(tmp.path()).unwrap();
        for result in [stack.services(), stack.services_strictly()] {
            let error = result.err().unwrap().to_string();
            assert!(
                error.contains("service directory name is not UTF-8"),
                "{error}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn strict_reads_skip_a_lost_found_they_may_not_enter() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = stack(&["plex"]);
        let lost = tmp.path().join(LOST_FOUND);
        fs::create_dir(&lost).unwrap();
        fs::set_permissions(&lost, fs::Permissions::from_mode(0o000)).unwrap();
        let stack = Stack::open(tmp.path()).unwrap();
        let ids: Vec<String> = stack
            .services_strictly()
            .unwrap()
            .iter()
            .map(Service::id)
            .collect();
        fs::set_permissions(&lost, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(ids, ["plex"]);
    }

    #[test]
    fn refuses_the_old_layout() {
        for old in ["app/plex", "core/dockflare"] {
            let tmp = stack(&[old]);
            let err = Stack::open(tmp.path()).err().unwrap().to_string();
            assert!(err.contains("old core/ and app/ folders"), "{err}");
        }
        let tmp = stack(&["plex"]);
        fs::create_dir(tmp.path().join("app")).unwrap();
        assert!(Stack::open(tmp.path()).is_err(), "an empty app/ is old too");
    }

    #[test]
    fn a_service_named_app_is_no_old_layout() {
        let tmp = stack(&["app"]);
        let stack = Stack::open(tmp.path()).unwrap();
        assert_eq!(ids(&stack), ["app"]);
    }

    #[test]
    fn a_linked_service_named_app_or_core_is_no_old_layout() {
        for name in ["app", "core"] {
            let tmp = TempDir::new().unwrap();
            fs::create_dir(tmp.path().join(name)).unwrap();
            std::os::unix::fs::symlink(
                "../../shared/x.yml",
                tmp.path().join(name).join(SERVICE_FILE),
            )
            .unwrap();
            let stack = Stack::open(tmp.path()).unwrap();
            assert_eq!(stack.linked_service_names().unwrap(), [name]);
        }
    }

    #[test]
    fn a_stack_has_a_marker_a_base_file_or_a_service() {
        let is_stack = |tmp: &TempDir| Stack::open(tmp.path()).unwrap().is_stack();
        let empty = stack(&[]);
        assert!(!is_stack(&empty));
        fs::create_dir(empty.path().join("unfinished")).unwrap();
        assert!(
            !is_stack(&empty),
            "a folder without compose.yml is no service"
        );
        assert!(is_stack(&stack(&["plex"])));
        let base = stack(&[]);
        fs::write(base.path().join(BASE_FILE), "").unwrap();
        assert!(is_stack(&base));
        let marked = stack(&[]);
        let opened = Stack::open(marked.path()).unwrap();
        assert!(opened.mark().unwrap());
        assert!(!opened.mark().unwrap());
        assert!(is_stack(&marked));
    }

    #[test]
    fn open_needs_a_directory() {
        let tmp = stack(&[]);
        let file = tmp.path().join("file");
        fs::write(&file, "").unwrap();
        assert!(Stack::open(&file).is_err());
        assert!(Stack::open(&tmp.path().join("missing")).is_err());
        assert!(Stack::open(tmp.path()).is_ok());
    }

    #[test]
    fn name_comes_from_the_root_as_given() {
        let tmp = stack(&["svc"]);
        let named = |root: PathBuf| Stack { root }.name().unwrap();
        let dir_name = tmp.path().file_name().unwrap().to_str().unwrap().to_owned();

        assert_eq!(named(tmp.path().join(".")), dir_name);
        assert_eq!(
            named(PathBuf::from(format!("{}/", tmp.path().display()))),
            dir_name
        );
        assert_eq!(named(tmp.path().join("svc/..")), dir_name);
    }

    #[cfg(unix)]
    #[test]
    fn name_keeps_a_symlinked_stack_name() {
        let tmp = stack(&["svc"]);
        let link = tmp.path().join("prod");
        std::os::unix::fs::symlink(tmp.path(), &link).unwrap();
        let stack = Stack::open(&link).unwrap();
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

    /// The one service named `name` in `stack`.
    fn one(stack: &Stack, name: &str) -> Service {
        let mut found = stack.matching(name).unwrap();
        assert_eq!(found.len(), 1, "{name}");
        found.remove(0)
    }

    #[test]
    fn matching_finds_the_service_of_a_name() {
        let tmp = stack(&["redis", "db"]);
        let stack = Stack::open(tmp.path()).unwrap();
        let ids = |name: &str| -> Vec<String> {
            let found = stack.matching(name).unwrap();
            found.iter().map(Service::id).collect()
        };
        assert_eq!(ids("redis"), ["redis"]);
        assert_eq!(ids("nope"), Vec::<String>::new());
    }

    #[test]
    fn a_stack_is_disabled_by_a_regular_root_marker_only() {
        let tmp = stack(&["plex"]);
        let stack = Stack::open(tmp.path()).unwrap();
        let enabled = || crate::target::is_enabled(tmp.path());
        assert!(enabled());
        assert!(stack.set_enabled(false).unwrap());
        assert!(!enabled());
        assert!(!stack.set_enabled(false).unwrap());
        // The service keeps its own state.
        assert!(one(&stack, "plex").is_enabled());
        assert!(stack.set_enabled(true).unwrap());
        assert!(!tmp.path().join(".disabled").exists());
        fs::create_dir(tmp.path().join(".disabled")).unwrap();
        assert!(enabled());
    }

    #[test]
    fn set_enabled_toggles_marker() {
        let tmp = stack(&["plex"]);
        let stack = Stack::open(tmp.path()).unwrap();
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
        let tmp = stack(&["web", "plain", "odd"]);
        fs::write(tmp.path().join("web").join(LOCAL_FILE), "").unwrap();
        fs::create_dir(tmp.path().join("odd").join(LOCAL_FILE)).unwrap();
        let stack = Stack::open(tmp.path()).unwrap();
        let local = |name: &str| one(&stack, name).local_path();

        assert_eq!(local("web").as_deref(), Some("web/compose.local.yml"));
        assert_eq!(local("plain"), None);
        assert_eq!(local("odd"), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_local_file_overrides_like_its_target() {
        let tmp = stack(&["web", "dangling"]);
        fs::write(tmp.path().join("web.local.yml"), "").unwrap();
        let link = |service: &str, target: &str| {
            let path = tmp.path().join(service).join(LOCAL_FILE);
            std::os::unix::fs::symlink(tmp.path().join(target), path).unwrap();
        };
        link("web", "web.local.yml");
        link("dangling", "missing.yml");
        let stack = Stack::open(tmp.path()).unwrap();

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
        let tmp = stack(&["plex"]);
        fs::create_dir(tmp.path().join("plex/.disabled")).unwrap();
        let stack = Stack::open(tmp.path()).unwrap();
        assert!(one(&stack, "plex").is_enabled());
    }

    #[test]
    fn classify_dangling_distinguishes_regular_symlinks_and_inspect_errors() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("compose.yml");
        fs::write(&file, "").unwrap();
        let link = tmp.path().join("link.yml");
        std::os::unix::fs::symlink(tmp.path().join("missing"), &link).unwrap();

        // A regular file is never reported as a dangling link even if target_exists returns false.
        assert!(!classify_dangling(&file, fs::symlink_metadata(&file), || Ok(false)).unwrap());
        assert!(classify_dangling(&link, fs::symlink_metadata(&link), || Ok(false)).unwrap());
        assert!(!classify_dangling(&link, fs::symlink_metadata(&link), || Ok(true)).unwrap());
        assert!(
            !classify_dangling(
                &file,
                Err(std::io::Error::from(ErrorKind::NotFound)),
                || Ok(false)
            )
            .unwrap()
        );
        assert!(
            classify_dangling(
                &file,
                Err(std::io::Error::from(ErrorKind::PermissionDenied)),
                || Ok(false)
            )
            .is_err()
        );
    }
}

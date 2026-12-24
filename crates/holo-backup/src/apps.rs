use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use holo_config::Config;
use holo_docker_core::view::{self, ComposeService};
use holo_log::note;
use tracing::warn;

use crate::manifest::{self, Archive, Kind, Manifest, Status};
use crate::rules::{self, Rules};

pub(crate) struct App {
    pub name: String,
    pub stack: String,
    pub source: PathBuf,
    pub rules: Rules,
    explicit: bool,
}

pub(crate) struct Plan {
    pub data: PathBuf,
    apps: Vec<App>,
    cli: Rules,
    addressed: bool,
}

pub(crate) struct Resolved {
    pub apps: Vec<App>,
    pub missing: Vec<String>,
}

impl Plan {
    pub(crate) fn load(
        config: &Config,
        password: &str,
        data: &Path,
        addresses: &[String],
        exclude: &[String],
    ) -> Result<Self> {
        let mut apps = registered(config, password, data)?;
        select(&mut apps, addresses)?;
        let mut cli = Rules::default();
        cli.add(exclude.iter().cloned(), "--exclude")?;
        Ok(Self {
            data: data.to_path_buf(),
            apps: apps.into_values().collect(),
            cli,
            addressed: !addresses.is_empty(),
        })
    }

    pub(crate) fn resolve(
        mut self,
        config: &Config,
        password: &str,
        manifest: &mut Manifest,
    ) -> Result<Resolved> {
        coverage(config, password, &self.data, &mut self.apps, manifest)?;
        let mut apps = Vec::new();
        let mut missing = Vec::new();
        for mut app in self.apps {
            if !selected(config, password, &app, self.addressed) {
                continue;
            }
            match has_data(config, password, &app, manifest) {
                DataFolder::Present => {
                    app.rules.exclude.extend_from_slice(&self.cli.exclude);
                    apps.push(app);
                }
                DataFolder::Missing => missing.push(app.name),
                DataFolder::Failed => {}
            }
        }
        Ok(Resolved { apps, missing })
    }
}

pub(crate) fn check_name(name: &str) -> Result<()> {
    if let Some(reason) = name_error(name) {
        anyhow::bail!("invalid app name {name:?}: {reason}");
    }
    Ok(())
}

pub(crate) fn name_error(name: &str) -> Option<&'static str> {
    // Leave room in a 255-byte file name for `.<name>.replaced-<time>`,
    // the longest name derived from the app name during backup or restore.
    if name.len() > 228 {
        Some("use at most 228 bytes")
    } else if name.contains(':') {
        Some("Docker bind paths cannot contain ':'")
    } else if name.is_empty()
        || name.starts_with('.')
        || name == "lost+found"
        || name.contains('/')
        || name.chars().any(char::is_control)
    {
        Some("use one visible service folder name with no control characters")
    } else {
        None
    }
}

fn selected(config: &Config, password: &str, app: &App, addressed: bool) -> bool {
    if addressed && !app.explicit {
        return false;
    }
    if let Some(reason) = name_error(&app.name) {
        warn!(
            "skipping app {}/{}: {reason}",
            mask(config, password, &app.stack),
            mask(config, password, &app.name.escape_debug().to_string())
        );
        return false;
    }
    if !app.rules.skip {
        return true;
    }
    let shown = mask(config, password, &app.name);
    if app.explicit {
        note!("address overrides skip for {shown}");
        true
    } else {
        note!("skip app {shown}");
        false
    }
}

enum DataFolder {
    Present,
    Missing,
    Failed,
}

fn mask(config: &Config, password: &str, text: &str) -> String {
    crate::restic::sanitize(config, None, password, text)
}

fn has_data(config: &Config, password: &str, app: &App, manifest: &mut Manifest) -> DataFolder {
    let path = &app.source;
    let shown_name = mask(config, password, &app.name);
    let display = mask(config, password, &path.display().to_string());
    let error = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => return DataFolder::Present,
        Ok(meta) if meta.is_symlink() => {
            format!("{display} is a link; holo backs up only real folders in data_dir")
        }
        Ok(_) => format!("{display} is not a data folder"),
        Err(err) if err.kind() == ErrorKind::NotFound => {
            note!("{shown_name} has no data folder");
            return DataFolder::Missing;
        }
        Err(err) => mask(
            config,
            password,
            &format!("inspect {}: {err}", path.display()),
        ),
    };
    warn!("app {shown_name} failed: {error}");
    let mut archive = Archive::new(
        Kind::App,
        app.name.clone(),
        Some(app.stack.clone()),
        "unavailable",
    );
    archive.status = Status::Failed;
    archive.error = Some(error);
    archive.failure_stage = Some("data folder");
    manifest.archives.push(archive);
    DataFolder::Failed
}

pub(crate) fn protect_stacks<'a>(
    stacks: impl IntoIterator<Item = (&'a String, &'a PathBuf)>,
    name: &str,
    folder: &Path,
) -> Result<()> {
    let folder = manifest::existing_prefix_or_dangling(folder)?;
    for (stack, root) in stacks {
        let root = manifest::existing_prefix(root)?;
        ensure!(
            !folder.starts_with(&root) && !root.starts_with(&folder),
            "the data folder of app `{name}` ({}) overlaps stack `{stack}` ({}); \
             holo backs up stack files and app data apart, so set data_dir to a folder outside \
             the stacks and move the app data there",
            folder.display(),
            root.display()
        );
    }
    Ok(())
}

fn registered(config: &Config, password: &str, data: &Path) -> Result<BTreeMap<String, App>> {
    let stacks = config.stacks();
    let mut apps = BTreeMap::new();
    for (stack, root) in stacks {
        for service in view::backup_services(root)
            .map_err(|err| anyhow::anyhow!("{}", mask(config, password, &format!("{err:#}"))))?
        {
            let name = service.name;
            let unsupported = name_error(&name).is_some();
            let source = data.join(&name);
            let rules = if unsupported {
                Rules::default()
            } else {
                protect_stacks(stacks, &name, &source).map_err(|err| {
                    anyhow::anyhow!("{}", mask(config, password, &format!("{err:#}")))
                })?;
                Rules::read(&service.dir).map_err(|err| {
                    anyhow::anyhow!("{}", mask(config, password, &format!("{err:#}")))
                })?
            };
            let app = App {
                name: name.clone(),
                stack: stack.clone(),
                source,
                rules,
                explicit: false,
            };
            let previous = apps.insert(name.clone(), app);
            ensure!(unsupported || previous.is_none(), "duplicate app `{name}`");
        }
    }
    Ok(apps)
}

fn select(apps: &mut BTreeMap<String, App>, addresses: &[String]) -> Result<()> {
    for address in addresses {
        let (stack, name) = address
            .split_once('/')
            .map_or((None, address.as_str()), |(stack, name)| {
                (Some(stack), name)
            });
        check_name(name)?;
        let app = apps
            .get_mut(name)
            .filter(|app| stack.is_none_or(|stack| app.stack == stack))
            .with_context(|| format!("unknown app address `{address}`"))?;
        app.explicit = true;
    }
    Ok(())
}

fn coverage(
    config: &Config,
    password: &str,
    data: &Path,
    apps: &mut [App],
    manifest: &mut Manifest,
) -> Result<()> {
    let mut warnings = Coverage::default();
    for stack in view::backup_view(config)
        .map_err(|err| anyhow::anyhow!("{}", mask(config, password, &format!("{err:#}"))))?
    {
        for service in stack.services.iter().filter(|service| !service.enabled) {
            note!(
                "disabled service {}: labels aren't read; use backup.toml",
                mask(config, password, &service.name)
            );
        }
        match stack.compose {
            Ok(services) => {
                for service in &services {
                    rules::apply_labels(service, &stack.name, data, apps).map_err(|err| {
                        anyhow::anyhow!("{}", mask(config, password, &format!("{err:#}")))
                    })?;
                    warnings.inspect(service, data, apps).map_err(|err| {
                        anyhow::anyhow!("{}", mask(config, password, &format!("{err:#}")))
                    })?;
                }
            }
            Err(err) => {
                warn!(
                    "could not resolve stack {}: {}; only backup.toml rules apply",
                    mask(config, password, &stack.name),
                    mask(config, password, &format!("{err:#}"))
                );
                if let Some(record) = manifest
                    .stacks
                    .iter_mut()
                    .find(|entry| entry.name == stack.name)
                {
                    record.labels_unread = true;
                }
            }
        }
    }
    warnings.report(config, password);
    unregistered(config, password, data, apps)?;
    Ok(())
}

#[derive(Default)]
struct Coverage {
    binds: BTreeSet<PathBuf>,
    volumes: BTreeSet<String>,
}

impl Coverage {
    fn inspect(&mut self, service: &ComposeService, data: &Path, apps: &[App]) -> Result<()> {
        self.volumes.extend(service.volumes.iter().cloned());
        for bind in rules::bind_sources(service, data)? {
            if !apps.iter().any(|app| bind.starts_with(&app.source)) {
                self.binds.insert(bind);
            }
        }
        Ok(())
    }

    fn report(self, config: &Config, password: &str) {
        for volume in self.volumes {
            warn!(
                "named volume {} is not backed up",
                mask(config, password, &volume)
            );
        }
        for bind in self.binds {
            warn!(
                "bind source {} is outside every app folder",
                mask(config, password, &bind.display().to_string())
            );
        }
    }
}

fn unregistered(config: &Config, password: &str, data: &Path, apps: &[App]) -> Result<()> {
    let entries = match fs::read_dir(data) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "read {}",
                    mask(config, password, &data.display().to_string())
                )
            });
        }
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if entry.file_type()?.is_dir()
            && !name.as_encoded_bytes().starts_with(b".")
            && !apps.iter().any(|app| name == app.name.as_str())
            && !runtime_folder(data, &name)
        {
            names.push(name);
        }
    }
    if !names.is_empty() {
        names.sort();
        let names: Vec<_> = names
            .iter()
            .map(|name| mask(config, password, &name.to_string_lossy()))
            .collect();
        note!(
            "folders in {} with no registered service, not backed up: {}",
            mask(config, password, &data.display().to_string()),
            names.join(", ")
        );
    }
    Ok(())
}

/// containerd keeps its `opt` plugin files in `/opt/containerd` by
/// default, so that folder is never an app folder.
fn runtime_folder(data: &Path, name: &std::ffi::OsStr) -> bool {
    data == Path::new("/opt") && name == "containerd"
}

#[cfg(test)]
mod tests {
    use super::*;
    use holo_docker_core::view::Bind;

    #[test]
    fn app_folders_must_not_overlap_a_registered_stack() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().canonicalize().unwrap();
        let root = data.join("stacks/media");
        fs::create_dir_all(&root).unwrap();
        let alias = data.join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        let stacks = BTreeMap::from([("media".to_owned(), root.clone())]);

        for folder in [root.clone(), root.join("alpha"), data.join("stacks"), alias] {
            let error = protect_stacks(&stacks, "alpha", &folder).unwrap_err();
            assert!(error.to_string().contains("overlaps stack `media`"));
        }
        protect_stacks(&stacks, "alpha", &data.join("alpha")).unwrap();
    }

    #[test]
    fn only_containerd_under_opt_is_a_runtime_folder() {
        let name = std::ffi::OsStr::new("containerd");
        assert!(runtime_folder(Path::new("/opt"), name));
        assert!(!runtime_folder(Path::new("/srv/apps"), name));
        assert!(!runtime_folder(
            Path::new("/opt"),
            std::ffi::OsStr::new("plex")
        ));
    }

    fn media_apps(root: &Path) -> [App; 2] {
        ["alpha", "beta"].map(|name| App {
            name: name.to_owned(),
            stack: "media".to_owned(),
            source: root.join(name),
            rules: Rules::default(),
            explicit: false,
        })
    }

    /// A Compose service with both backup labels that binds `folders`.
    fn labelled(name: &str, root: &Path, folders: &[&str]) -> ComposeService {
        ComposeService {
            name: name.to_owned(),
            backup_labels: BTreeMap::from([
                ("holo.backup.skip".to_owned(), "true".to_owned()),
                (
                    "holo.backup.exclude".to_owned(),
                    "logs\n!logs/current".to_owned(),
                ),
            ]),
            nocow_label: None,
            binds: folders
                .iter()
                .map(|folder| Bind {
                    source: root.join(folder),
                })
                .collect(),
            volumes: Vec::new(),
            mounts: Vec::new(),
        }
    }

    /// Whether `app` is skipped, and its exclude patterns.
    fn rules_of(app: &App) -> (bool, Vec<&str>) {
        let patterns = app.rules.exclude.iter();
        (
            app.rules.skip,
            patterns.map(|rule| rule.pattern.as_str()).collect(),
        )
    }

    #[test]
    fn labels_add_to_file_rules_only_for_the_bound_app() {
        let root = Path::new("/data");
        let mut apps = media_apps(root);
        apps[0]
            .rules
            .add(["cache".to_owned()], "backup.toml")
            .unwrap();
        let service = labelled("worker", root, &["alpha/cache"]);
        rules::apply_labels(&service, "media", root, &mut apps).unwrap();
        assert_eq!(
            rules_of(&apps[0]),
            (true, vec!["cache", "logs", "!logs/current"])
        );
        assert_eq!(rules_of(&apps[1]), (false, vec![]));
    }

    #[test]
    fn the_name_of_a_service_with_two_app_folders_chooses_the_app() {
        let root = Path::new("/data");
        let folders = ["alpha/downloads", "beta"];
        let mut apps = media_apps(root);
        let service = labelled("beta", root, &folders);
        rules::apply_labels(&service, "media", root, &mut apps).unwrap();
        assert_eq!(rules_of(&apps[0]), (false, vec![]));
        assert_eq!(rules_of(&apps[1]), (true, vec!["logs", "!logs/current"]));

        // holo cannot know whose labels these are, so it uses them for none.
        for (name, stack) in [("worker", "media"), ("beta", "other")] {
            let mut apps = media_apps(root);
            let service = labelled(name, root, &folders);
            rules::apply_labels(&service, stack, root, &mut apps).unwrap();
            for app in &apps {
                assert_eq!(rules_of(app), (false, vec![]), "{stack}/{name}");
            }
        }
    }
}

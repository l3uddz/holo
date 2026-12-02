use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use holo_config::Config;
use holo_docker::view::{self, ComposeService};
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
        data: &Path,
        addresses: &[String],
        exclude: &[String],
    ) -> Result<Self> {
        let mut apps = registered(config, data)?;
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

    pub(crate) fn resolve(mut self, config: &Config, manifest: &mut Manifest) -> Result<Resolved> {
        coverage(config, &self.data, &mut self.apps, manifest)?;
        let mut apps = Vec::new();
        let mut missing = Vec::new();
        for mut app in self.apps {
            if !selected(&app, self.addressed) {
                continue;
            }
            match has_data(&app, manifest) {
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

fn selected(app: &App, addressed: bool) -> bool {
    if addressed && !app.explicit {
        return false;
    }
    if let Some(reason) = name_error(&app.name) {
        warn!(
            "skipping app {}/{}: {reason}",
            app.stack,
            app.name.escape_debug()
        );
        return false;
    }
    if !app.rules.skip {
        return true;
    }
    if app.explicit {
        note!("address overrides skip for {}", app.name);
        true
    } else {
        note!("skip app {}", app.name);
        false
    }
}

enum DataFolder {
    Present,
    Missing,
    Failed,
}

fn has_data(app: &App, manifest: &mut Manifest) -> DataFolder {
    let path = &app.source;
    let error = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => return DataFolder::Present,
        Ok(meta) if meta.is_symlink() => {
            format!(
                "{} is a link; holo backs up only real folders in data_dir",
                path.display()
            )
        }
        Ok(_) => format!("{} is not a data folder", path.display()),
        Err(err) if err.kind() == ErrorKind::NotFound => {
            note!("{} has no data folder", app.name);
            return DataFolder::Missing;
        }
        Err(err) => format!("inspect {}: {err}", path.display()),
    };
    warn!("app {} failed: {error}", app.name);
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
    // A link that does not resolve fails for its own app later, so here
    // only its parent folder must lie outside the stacks.
    let folder = manifest::existing_prefix(folder).or_else(|err| {
        let (Some(parent), Some(file)) = (folder.parent(), folder.file_name()) else {
            return Err(err);
        };
        if !fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_symlink()) {
            return Err(err);
        }
        Ok(manifest::existing_prefix(parent)?.join(file))
    })?;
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

fn registered(config: &Config, data: &Path) -> Result<BTreeMap<String, App>> {
    let stacks = config.stacks();
    let mut apps = BTreeMap::new();
    for (stack, root) in stacks {
        for service in view::backup_services(root)? {
            let name = service.name;
            let unsupported = name_error(&name).is_some();
            let source = data.join(&name);
            let rules = if unsupported {
                Rules::default()
            } else {
                protect_stacks(stacks, &name, &source)?;
                Rules::read(&service.dir)?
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

fn coverage(config: &Config, data: &Path, apps: &mut [App], manifest: &mut Manifest) -> Result<()> {
    let mut warnings = Coverage::default();
    for stack in view::backup_view(config)? {
        for service in stack.services.iter().filter(|service| !service.enabled) {
            note!(
                "disabled service {}: labels aren't read; use backup.toml",
                service.name
            );
        }
        match stack.compose {
            Ok(services) => {
                for service in &services {
                    rules::apply_labels(service, data, apps)?;
                    warnings.inspect(service, data, apps)?;
                }
            }
            Err(err) => {
                warn!(
                    "could not resolve stack {}: {err:#}; only backup.toml rules apply",
                    stack.name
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
    warnings.report();
    unregistered(data, apps)?;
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

    fn report(self) {
        for volume in self.volumes {
            warn!("named volume {volume} is not backed up");
        }
        for bind in self.binds {
            warn!("bind source {} is outside every app folder", bind.display());
        }
    }
}

fn unregistered(data: &Path, apps: &[App]) -> Result<()> {
    let entries = match fs::read_dir(data) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err).with_context(|| format!("read {}", data.display())),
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
        let names: Vec<_> = names.iter().map(|name| name.to_string_lossy()).collect();
        note!(
            "folders in {} with no registered service, not backed up: {}",
            data.display(),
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
    use holo_docker::view::Bind;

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

    #[test]
    fn labels_add_to_file_rules_only_for_the_bound_app() {
        let root = Path::new("/data");
        let mut apps = ["alpha", "beta"].map(|name| App {
            name: name.to_owned(),
            stack: "media".to_owned(),
            source: root.join(name),
            rules: Rules::default(),
            explicit: false,
        });
        apps[0]
            .rules
            .add(["cache".to_owned()], "backup.toml")
            .unwrap();
        let mut service = ComposeService {
            name: "worker".to_owned(),
            backup_labels: BTreeMap::from([
                ("holo.backup.skip".to_owned(), "true".to_owned()),
                (
                    "holo.backup.exclude".to_owned(),
                    "logs\n!logs/current".to_owned(),
                ),
            ]),
            binds: vec![Bind {
                source: root.join("alpha/cache"),
            }],
            volumes: Vec::new(),
        };
        rules::apply_labels(&service, root, &mut apps).unwrap();
        assert_eq!(
            apps[0]
                .rules
                .exclude
                .iter()
                .map(|rule| rule.pattern.as_str())
                .collect::<Vec<_>>(),
            ["cache", "logs", "!logs/current"]
        );
        assert!(apps[0].rules.skip);
        assert!(!apps[1].rules.skip);
        assert_eq!(apps[1].rules.exclude.len(), 0);

        service.binds.push(Bind {
            source: root.join("beta"),
        });
        let error = rules::apply_labels(&service, root, &mut apps).unwrap_err();
        assert!(error.to_string().contains("worker"));
    }
}

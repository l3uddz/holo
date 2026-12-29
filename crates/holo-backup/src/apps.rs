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

#[cfg(test)]
impl App {
    pub(crate) fn stub(name: &str, stack: &str, source: PathBuf) -> Self {
        Self {
            name: name.to_owned(),
            stack: stack.to_owned(),
            source,
            rules: Rules::default(),
            explicit: false,
        }
    }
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

    #[test]
    fn apply_labels_handles_single_label_and_unsupported_app_combinations() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        let make_app = |name: &str| App {
            name: name.to_owned(),
            stack: "media".to_owned(),
            source: data.join(name),
            rules: Rules::default(),
            explicit: false,
        };
        let make_svc = |name: &str, labels: Vec<(&str, &str)>, folders: &[&str]| ComposeService {
            name: name.to_owned(),
            backup_labels: labels
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            nocow_label: None,
            binds: folders
                .iter()
                .map(|f| Bind {
                    source: data.join(f),
                })
                .collect(),
            volumes: Vec::new(),
            mounts: Vec::new(),
        };

        let mut apps = vec![make_app("alpha")];
        let exclude_only = make_svc("alpha", vec![("holo.backup.exclude", "cache/")], &["alpha"]);
        rules::apply_labels(&exclude_only, "media", &data, &mut apps).unwrap();
        assert_eq!(rules_of(&apps[0]), (false, vec!["cache/"]));

        let mut apps = vec![make_app("alpha")];
        let skip_only = make_svc("alpha", vec![("holo.backup.skip", "true")], &["alpha"]);
        rules::apply_labels(&skip_only, "media", &data, &mut apps).unwrap();
        assert_eq!(rules_of(&apps[0]), (true, vec![]));

        let mut apps = vec![make_app(".hidden")];
        let only_bad = make_svc("svc", vec![("holo.backup.skip", "true")], &[".hidden"]);
        rules::apply_labels(&only_bad, "media", &data, &mut apps).unwrap();
        assert!(!apps[0].rules.skip);

        let mut apps = vec![make_app(".hidden"), make_app("alpha")];
        let one_each = make_svc(
            "alpha",
            vec![("holo.backup.skip", "true")],
            &[".hidden", "alpha"],
        );
        rules::apply_labels(&one_each, "media", &data, &mut apps).unwrap();
        assert!(!apps[1].rules.skip);

        let mut apps = vec![make_app(".hidden"), make_app("alpha"), make_app("beta")];
        let two_good = make_svc(
            "beta",
            vec![("holo.backup.skip", "true")],
            &[".hidden", "alpha", "beta"],
        );
        rules::apply_labels(&two_good, "media", &data, &mut apps).unwrap();
        assert!(!apps[1].rules.skip);
        assert!(apps[2].rules.skip);
    }

    #[test]
    fn name_error_and_check_name_enforce_length_and_character_rules() {
        let exact_228 = "a".repeat(228);
        assert_eq!(name_error(&exact_228), None);
        check_name(&exact_228).unwrap();

        let over_228 = "a".repeat(229);
        assert!(name_error(&over_228).is_some());
        assert!(check_name(&over_228).is_err());

        for bad in ["", ".dot", "lost+found", "a/b", "a:b", "a\tb", "a\nb"] {
            assert!(name_error(bad).is_some(), "{bad:?}");
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }

    fn test_app(data: &Path, name: &str, skip: bool, explicit: bool) -> App {
        App {
            name: name.to_owned(),
            stack: "media".to_owned(),
            source: data.join(name),
            rules: Rules {
                skip,
                exclude: Vec::new(),
            },
            explicit,
        }
    }

    #[test]
    fn selected_and_mask_handle_skip_address_and_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        fs::write(dir.path().join("env.toml"), "TOK = \"s3cr3t\"\n").unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        assert_eq!(
            mask(&config, "pw9", "s3cr3t and pw9"),
            "******** and ********"
        );
        for (name, skip, explicit, addressed, expected) in [
            ("a", false, false, false, true),
            ("a", false, false, true, false),
            ("a", false, true, true, true),
            ("a", true, false, false, false),
            ("a", true, true, true, true),
            (".bad", false, true, false, false),
        ] {
            assert_eq!(
                selected(
                    &config,
                    "",
                    &test_app(&data, name, skip, explicit),
                    addressed
                ),
                expected
            );
        }
    }

    #[test]
    fn has_data_classifies_dirs_missing_links_files_and_errors() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        fs::create_dir(data.join("real")).unwrap();
        fs::write(data.join("file"), "x").unwrap();
        symlink(data.join("real"), data.join("link")).unwrap();
        let mut manifest = Manifest::new(&config, "0.32.0", "20261220T030000Z".into()).unwrap();

        assert!(matches!(
            has_data(
                &config,
                "",
                &test_app(&data, "real", false, false),
                &mut manifest
            ),
            DataFolder::Present
        ));
        assert!(matches!(
            has_data(
                &config,
                "",
                &test_app(&data, "absent", false, false),
                &mut manifest
            ),
            DataFolder::Missing
        ));
        for (name, expected_msg) in [
            ("link", "is a link"),
            ("file", "is not a data folder"),
            ("file/child", "inspect"),
        ] {
            assert!(matches!(
                has_data(
                    &config,
                    "",
                    &test_app(&data, name, false, false),
                    &mut manifest
                ),
                DataFolder::Failed
            ));
            let err = manifest.archives.last().unwrap().error.as_deref().unwrap();
            assert!(err.contains(expected_msg), "{name}: {err}");
        }
    }

    #[test]
    fn select_and_coverage_filter_apps_and_report_warnings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let data = root.join("data");
        fs::create_dir_all(data.join("alpha")).unwrap();
        let config = Config::load_from(root.join("config.toml"), |_| None).unwrap();
        let mut map = BTreeMap::from([
            ("alpha".to_owned(), test_app(&data, "alpha", false, false)),
            (
                "beta".to_owned(),
                App {
                    stack: "other".to_owned(),
                    ..test_app(&data, "beta", false, false)
                },
            ),
        ]);
        select(&mut map, &["media/alpha".to_owned()]).unwrap();
        assert!(map["alpha"].explicit);
        assert!(!map["beta"].explicit);
        assert!(select(&mut map, &["other/alpha".to_owned()]).is_err());

        let apps_slice: Vec<App> = map.into_values().collect();
        let mut cov = Coverage::default();
        let mut svc = labelled("alpha", &data, &["alpha/cfg", "outside"]);
        svc.volumes.push("named_vol".to_owned());
        cov.inspect(&svc, &data, &apps_slice).unwrap();
        assert_eq!(cov.volumes, BTreeSet::from(["named_vol".to_owned()]));
        assert_eq!(cov.binds, BTreeSet::from([data.join("outside")]));
        let logs = capture_apps_logs(|| cov.report(&config, ""));
        assert!(
            logs.contains("named volume named_vol is not backed up"),
            "{logs}"
        );
        assert!(logs.contains("outside every app folder"), "{logs}");
    }

    #[test]
    fn unregistered_lists_only_visible_unknown_dirs_and_handles_missing_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let data = root.join("data");
        fs::create_dir_all(data.join("alpha")).unwrap();
        fs::create_dir_all(data.join(".hidden")).unwrap();
        fs::create_dir_all(data.join("stray")).unwrap();
        fs::write(data.join("plain-file"), "x").unwrap();

        let config = Config::load_from(root.join("config.toml"), |_| None).unwrap();
        let apps_slice = vec![test_app(&data, "alpha", false, false)];
        let logs = capture_apps_logs(|| unregistered(&config, "", &data, &apps_slice).unwrap());
        assert!(logs.contains("stray"), "{logs}");
        assert!(!logs.contains(".hidden"), "{logs}");
        assert!(!logs.contains("plain-file"), "{logs}");
        assert!(!logs.contains("alpha"), "{logs}");

        unregistered(&config, "", &root.join("no-such-dir"), &apps_slice).unwrap();
        assert!(unregistered(&config, "", &data.join("plain-file"), &apps_slice).is_err());
    }

    #[test]
    fn plan_load_and_resolve_discover_stacks_apply_labels_and_handle_errors() {
        const PROBE_ENV: &str = "HOLO_TEST_APPS_PLAN_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let tmp = crate::test_support::clean_tempdir();
            let root = tmp.path().canonicalize().unwrap();
            setup_apps_plan_fixture(&root);
            run_apps_plan_probe(&root);
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        crate::test_support::write_exec_script(
            &bin_root.join("docker"),
            "#!/bin/sh\ncase \"$PWD\" in\n  */broken) printf 'bad compose\\n' >&2; exit 1;;\n  *) printf '{\"services\":{\"alpha\":{\"image\":\"alpine\"}}}\\n';;\nesac\n",
        );

        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "apps::tests::plan_load_and_resolve_discover_stacks_apply_labels_and_handle_errors",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", &bin_root)
            .env(PROBE_ENV, crate::test_support::probe_token())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn setup_apps_plan_fixture(root: &Path) {
        let data = root.join("data");
        let media = root.join("stacks/media");
        let broken = root.join("stacks/broken");
        for d in [
            data.join("alpha"),
            media.join("alpha"),
            media.join("gamma"),
            media.join("disabledsvc"),
            broken.join("badsvc"),
        ] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(media.join(".holo-stack"), "").unwrap();
        fs::write(broken.join(".holo-stack"), "").unwrap();
        for (dir, svc) in [
            (&media, "alpha"),
            (&media, "gamma"),
            (&media, "disabledsvc"),
            (&broken, "badsvc"),
        ] {
            fs::write(
                dir.join(format!("{svc}/compose.yml")),
                format!("services:\n  {svc}:\n    image: alpine\n"),
            )
            .unwrap();
        }
        fs::write(media.join("disabledsvc/.disabled"), "").unwrap();
    }

    fn run_apps_plan_probe(root: &Path) {
        let data = root.join("data");
        let cfg_path = root.join("config.toml");
        fs::write(
            &cfg_path,
            format!(
                "data_dir = {:?}\n[stacks]\nmedia = {:?}\nbroken = {:?}\n",
                data.display().to_string(),
                root.join("stacks/media").display().to_string(),
                root.join("stacks/broken").display().to_string()
            ),
        )
        .unwrap();
        let config = Config::load_from(cfg_path, |_| None).unwrap();

        let plan = Plan::load(&config, "", &data, &[], &["*.tmp".to_owned()]).unwrap();
        assert!(!plan.addressed);
        let mut manifest = Manifest::new(&config, "0.32.0", "20261220T030000Z".into()).unwrap();
        let mut res = None;
        let logs = capture_apps_logs(|| {
            res = Some(plan.resolve(&config, "", &mut manifest).unwrap());
        });
        let resolved = res.unwrap();
        let names: Vec<_> = resolved.apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["alpha"]);
        assert_eq!(resolved.missing, ["badsvc", "disabledsvc", "gamma"]);
        assert!(
            manifest
                .stacks
                .iter()
                .find(|s| s.name == "broken")
                .unwrap()
                .labels_unread
        );
        assert!(logs.contains("disabled service disabledsvc"), "{logs}");

        let addressed = Plan::load(&config, "", &data, &["media/gamma".to_owned()], &[]).unwrap();
        assert!(addressed.addressed);
        let mut m2 = Manifest::new(&config, "0.32.0", "20261220T030000Z".into()).unwrap();
        let r2 = addressed.resolve(&config, "", &mut m2).unwrap();
        assert!(r2.apps.is_empty());
        assert_eq!(r2.missing, ["gamma"]);
    }

    fn capture_apps_logs<T>(operation: impl FnOnce() -> T) -> String {
        use std::fmt::{self, Write as _};
        use std::sync::{Arc, Mutex};
        use tracing::field::{Field, Visit};
        use tracing::span::{Attributes, Id, Record};
        use tracing::{Event, Metadata, Subscriber};

        struct Msg(String);
        impl Visit for Msg {
            fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
                if field.name() == "message" {
                    let _ = write!(self.0, "{value:?}");
                }
            }
            fn record_str(&mut self, field: &Field, value: &str) {
                if field.name() == "message" {
                    self.0.push_str(value);
                }
            }
        }
        struct Collect(Arc<Mutex<Vec<String>>>);
        impl Subscriber for Collect {
            fn enabled(&self, _: &Metadata<'_>) -> bool {
                true
            }
            fn new_span(&self, _: &Attributes<'_>) -> Id {
                Id::from_u64(1)
            }
            fn record(&self, _: &Id, _: &Record<'_>) {}
            fn record_follows_from(&self, _: &Id, _: &Id) {}
            fn event(&self, event: &Event<'_>) {
                let mut msg = Msg(String::new());
                event.record(&mut msg);
                self.0.lock().unwrap().push(msg.0);
            }
            fn enter(&self, _: &Id) {}
            fn exit(&self, _: &Id) {}
        }

        let lines = Arc::new(Mutex::new(Vec::new()));
        let sub = Collect(Arc::clone(&lines));
        let _ = tracing::subscriber::with_default(sub, operation);
        lines.lock().unwrap().join("\n")
    }
}

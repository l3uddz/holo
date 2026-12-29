use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use holo_config::Config;
use holo_log::{detail, note};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::proc;
use crate::signals::Interrupt;

const INSPECT: &str = "{{json .Id}} {{json .Name}} {{json .Mounts}} {{json .HostConfig.NetworkMode}} {{json (index .Config.Labels \"holo.backup.stop\")}} {{json .HostConfig.AutoRemove}} {{json .State.Paused}}";

pub(crate) struct Containers {
    items: Vec<Container>,
    secrets: Vec<String>,
}

/// A container that holo stops: Docker acts on its ID, and messages show
/// its name.
pub(crate) struct Target {
    pub id: String,
    pub name: String,
}

/// The containers a backup stops, in start order, and the ones it keeps
/// running only because of `holo.backup.stop: "false"`.
pub(crate) struct Selection {
    pub stop: Vec<Target>,
    pub kept: Vec<String>,
}

enum Choice {
    Ignore,
    Stop,
    Keep,
}

#[derive(Deserialize)]
#[serde(from = "ContainerRow")]
struct Container {
    id: String,
    name: String,
    mounts: Vec<Mount>,
    network_mode: String,
    backup_stop: Option<String>,
    auto_remove: bool,
    paused: bool,
}

#[derive(Deserialize)]
struct ContainerRow(
    String,
    String,
    Vec<Mount>,
    String,
    Option<String>,
    bool,
    bool,
);

impl From<ContainerRow> for Container {
    fn from(row: ContainerRow) -> Self {
        Self {
            id: row.0,
            name: row.1,
            mounts: row.2,
            network_mode: row.3,
            backup_stop: row.4,
            auto_remove: row.5,
            paused: row.6,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Mount {
    #[serde(rename = "Type")]
    kind: String,
    source: PathBuf,
    #[serde(rename = "RW")]
    writable: bool,
}

impl Containers {
    pub(crate) fn read(config: &Config) -> Result<Self> {
        let mut this = Self::read_with(
            || proc::docker_output(config, ["ps", "-q"]),
            |ids| {
                proc::containers(
                    config,
                    ["inspect", "--format", INSPECT]
                        .into_iter()
                        .chain(ids.iter().copied()),
                    |stderr| stderr.lines().all(|line| missing(line, "object")),
                )
            },
        )?;
        this.secrets = collect_mask_secrets(config);
        Ok(this)
    }

    pub(crate) fn read_cancellable(
        config: &Config,
        interrupt: &Interrupt,
        timeout: Duration,
    ) -> Result<Self> {
        let mut this = Self::read_with(
            || proc::docker_output_cancellable(config, ["ps", "-q"], interrupt, timeout),
            |ids| {
                proc::containers_cancellable(
                    config,
                    ["inspect", "--format", INSPECT]
                        .into_iter()
                        .chain(ids.iter().copied()),
                    |stderr| stderr.lines().all(|line| missing(line, "object")),
                    interrupt,
                    timeout,
                )
            },
        )?;
        this.secrets = collect_mask_secrets(config);
        Ok(this)
    }

    fn read_with(
        list_ids: impl FnOnce() -> Result<String>,
        inspect_chunk: impl Fn(&[&str]) -> Result<String>,
    ) -> Result<Self> {
        let list = list_ids()?;
        let mut containers = Vec::new();
        for ids in list.split_whitespace().collect::<Vec<_>>().chunks(128) {
            let output = inspect_chunk(ids)?;
            for line in output.lines() {
                let mut parts =
                    serde_json::Deserializer::from_str(line).into_iter::<serde_json::Value>();
                let values: Vec<_> = (&mut parts)
                    .collect::<std::result::Result<_, _>>()
                    .map_err(|_| anyhow::anyhow!("invalid docker inspect response"))?;
                containers.push(
                    serde_json::from_value(serde_json::Value::Array(values))
                        .map_err(|_| anyhow::anyhow!("invalid docker inspect fields"))?,
                );
            }
        }
        Ok(Self {
            items: containers,
            secrets: Vec::new(),
        })
    }

    /// Containers in start order, providers before dependents.
    pub(crate) fn for_restore(&self, app: &Path, data: &Path) -> Result<Vec<Target>> {
        Ok(self.select(app, data, true, &mut BTreeSet::new())?.stop)
    }

    pub(crate) fn for_backup(
        &self,
        app: &Path,
        data: &Path,
        warned: &mut BTreeSet<String>,
    ) -> Result<Selection> {
        self.select(app, data, false, warned)
    }

    /// Running containers affected by migrating any of `targets` (all strictly
    /// inside canonical `data`) to btrfs `nodatacow`, in start order.
    ///
    /// Matches both ancestor and descendant binds (writable or read-only),
    /// ignores `holo.backup.stop: "false"`, includes `container:` dependents,
    /// refuses `--rm`, paused, and writable broad binds of `data` or above,
    /// and warns on read-only broad binds.
    pub(crate) fn for_nocow(&self, targets: &[PathBuf], data: &Path) -> Result<Vec<Target>> {
        let mut chosen = BTreeSet::new();
        let mut ro_broad = Vec::new();
        for (i, container) in self.items.iter().enumerate() {
            match container.applies_nocow(targets, data)? {
                NocowMatch::Stop => {
                    chosen.insert(i);
                }
                NocowMatch::ReadOnlyBroad(source) => ro_broad.push((i, source)),
                NocowMatch::Ignore => {}
            }
        }
        let providers = self.providers();
        add_dependents(&providers, &mut chosen);
        let mut warned = BTreeSet::new();
        for (i, source) in ro_broad {
            if !chosen.contains(&i) {
                self.items[i].warn_broad(&source, &self.secrets, &mut warned);
            }
        }
        for container in chosen.iter().map(|&i| &self.items[i]) {
            container.check_restorable()?;
        }
        ordered(&self.items, &providers, &chosen)
    }

    fn select(
        &self,
        app: &Path,
        data: &Path,
        restore: bool,
        warned: &mut BTreeSet<String>,
    ) -> Result<Selection> {
        let mut chosen = BTreeSet::new();
        let mut kept = BTreeSet::new();
        for (i, container) in self.items.iter().enumerate() {
            match container.applies(app, data, restore, &self.secrets, warned)? {
                Choice::Stop => {
                    chosen.insert(i);
                }
                Choice::Keep => {
                    kept.insert(i);
                }
                Choice::Ignore => {}
            }
        }
        let providers = self.providers();
        add_dependents(&providers, &mut chosen);
        for container in chosen.iter().map(|&i| &self.items[i]) {
            container.check_restorable()?;
        }
        Ok(Selection {
            stop: ordered(&self.items, &providers, &chosen)?,
            // A dependent of a stopped provider stops with it, label or not.
            kept: kept
                .difference(&chosen)
                .map(|&i| self.items[i].name().to_owned())
                .collect(),
        })
    }

    fn providers(&self) -> BTreeMap<usize, usize> {
        self.items
            .iter()
            .enumerate()
            .filter_map(|(i, container)| {
                let target = container.network_mode.strip_prefix("container:")?;
                let provider = self.resolve_provider(target)?;
                Some((i, provider))
            })
            .collect()
    }

    /// Resolves `target` from `network_mode: container:<target>`, matching
    /// exact full container ID or exact container name across all containers
    /// before falling back to a unique hexadecimal ID prefix.
    fn resolve_provider(&self, target: &str) -> Option<usize> {
        if target.is_empty() {
            return None;
        }
        if let Some(pos) = self
            .items
            .iter()
            .position(|container| container.id == target || container.name() == target)
        {
            return Some(pos);
        }
        if !target.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut matches = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, container)| container.id.starts_with(target))
            .map(|(index, _)| index);
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }
}

fn collect_mask_secrets(config: &Config) -> Vec<String> {
    let mut secrets: Vec<String> = config
        .secret_values()
        .into_iter()
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect();
    if let Ok(pw) = std::env::var("RESTIC_PASSWORD")
        && !pw.is_empty()
    {
        secrets.push(pw);
    }
    secrets
}

fn mask_secrets(secrets: &[String], text: &str) -> String {
    let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
    holo_log::mask_text_with(text, &refs)
}

impl Container {
    fn name(&self) -> &str {
        self.name.trim_start_matches('/')
    }

    /// Refuses a container that holo cannot bring back as it was after it
    /// stops it: one that Docker removes when it stops, or a paused one,
    /// which Docker resumes to stop it.
    fn check_restorable(&self) -> Result<()> {
        ensure!(
            !self.auto_remove,
            "container {} is removed when it stops (--rm), so holo cannot start it again; \
             wait until it ends or stop it, then run again",
            self.name()
        );
        ensure!(
            !self.paused,
            "container {} is paused, and Docker resumes a paused container to stop it; \
             unpause or stop it, then run again",
            self.name()
        );
        Ok(())
    }

    fn applies(
        &self,
        app: &Path,
        data: &Path,
        restore: bool,
        secrets: &[String],
        warned: &mut BTreeSet<String>,
    ) -> Result<Choice> {
        let mut affected = false;
        let mut broad = None;
        for mount in self.mounts.iter().filter(|mount| mount.kind == "bind") {
            if !restore && !mount.writable {
                continue;
            }
            let source = crate::rules::bind_source(&mount.source)?;
            if !restore && data.starts_with(&source) {
                broad.get_or_insert(source);
            } else {
                affected |= source.starts_with(app);
            }
        }
        if !affected {
            if let Some(source) = broad {
                self.warn_broad(&source, secrets, warned);
            }
            return Ok(Choice::Ignore);
        }
        Ok(if restore || self.backup_stop.as_deref() != Some("false") {
            Choice::Stop
        } else {
            Choice::Keep
        })
    }

    fn warn_broad(&self, source: &Path, secrets: &[String], warned: &mut BTreeSet<String>) {
        if warned.insert(self.id.clone()) {
            warn!(
                "container {} binds all of data_dir through {}; it will keep running",
                mask_secrets(secrets, self.name()),
                mask_secrets(secrets, &source.display().to_string())
            );
        }
    }

    fn applies_nocow(&self, targets: &[PathBuf], data: &Path) -> Result<NocowMatch> {
        let mut affected = false;
        let mut ro_broad = None;
        for mount in self.mounts.iter().filter(|mount| mount.kind == "bind") {
            let source = crate::rules::bind_source(&mount.source)?;
            if data.starts_with(&source) {
                ensure!(
                    !mount.writable,
                    "container {} has a writable bind of {} covering data_dir {}; \
                     stop it before migrating",
                    self.name(),
                    source.display(),
                    data.display()
                );
                ro_broad.get_or_insert(source);
            } else if source.starts_with(data)
                && targets
                    .iter()
                    .any(|target| source.starts_with(target) || target.starts_with(&source))
            {
                affected = true;
            }
        }
        Ok(if affected {
            NocowMatch::Stop
        } else if let Some(source) = ro_broad {
            NocowMatch::ReadOnlyBroad(source)
        } else {
            NocowMatch::Ignore
        })
    }
}

enum NocowMatch {
    Stop,
    ReadOnlyBroad(PathBuf),
    Ignore,
}

fn add_dependents(providers: &BTreeMap<usize, usize>, chosen: &mut BTreeSet<usize>) {
    for _ in 0..providers.len() {
        let mut added = false;
        for (&dependent, provider) in providers {
            if chosen.contains(provider) {
                added |= chosen.insert(dependent);
            }
        }
        if !added {
            break;
        }
    }
}

fn ordered(
    containers: &[Container],
    providers: &BTreeMap<usize, usize>,
    chosen: &BTreeSet<usize>,
) -> Result<Vec<Target>> {
    let mut pending = chosen.clone();
    let mut result = Vec::new();
    while !pending.is_empty() {
        let count = pending.len();
        let ready: Vec<_> = pending
            .iter()
            .copied()
            .filter(|i| providers.get(i).is_none_or(|p| !pending.contains(p)))
            .collect();
        for i in ready {
            pending.remove(&i);
            result.push(Target {
                id: containers[i].id.clone(),
                name: containers[i].name().to_owned(),
            });
        }
        ensure!(
            count != pending.len(),
            "containers form a cycle of network namespace dependencies"
        );
    }
    Ok(result)
}

#[derive(Serialize, Deserialize)]
struct Journal {
    app: String,
    ids: Vec<String>,
    /// The name of each ID, for messages. A journal from holo 0.11.0
    /// has none.
    #[serde(default)]
    names: Vec<String>,
}

impl Journal {
    fn new(app: &str, targets: Vec<Target>) -> Self {
        let (ids, names) = targets.into_iter().map(|t| (t.id, t.name)).unzip();
        Self {
            app: app.to_owned(),
            ids,
            names,
        }
    }

    fn into_targets(self) -> Vec<Target> {
        let mut names = self.names.into_iter();
        self.ids
            .into_iter()
            .map(|id| {
                let name = names
                    .next()
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| short(&id).to_owned());
                Target { id, name }
            })
            .collect()
    }
}

fn short(id: &str) -> &str {
    id.get(..12).unwrap_or(id)
}

pub(crate) fn journal(config: &Config) -> PathBuf {
    config.path().with_file_name("backup-stopped")
}

/// Whether containers that holo stopped are still waiting to start: their
/// journal exists. Then no other app may be stopped in this run.
pub(crate) fn pending(config: &Config) -> bool {
    journal(config).exists()
}

pub(crate) fn recover(config: &Config) -> Result<()> {
    let path = journal(config);
    let input = match fs::read_to_string(&path) {
        Ok(input) => input,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err).context("read backup-stopped"),
    };
    let mut saved: Journal =
        toml::from_str(&input).map_err(|_| anyhow::anyhow!("invalid backup-stopped journal"))?;
    validate_ids(&saved.ids)?;
    note!(
        "recovering containers for {} from an interrupted backup or restore",
        saved.app
    );
    let present = proc::docker_output(config, ["ps", "-aq", "--no-trunc"])?;
    let present: BTreeSet<_> = present.lines().collect();
    let app = std::mem::take(&mut saved.app);
    let targets = saved.into_targets().into_iter().filter(|target| {
        if present.contains(target.id.as_str()) {
            true
        } else {
            note!("container {} no longer exists", target.name);
            false
        }
    });
    start_containers(config, &app, targets)
}

fn missing(line: &str, kind: &str) -> bool {
    line.strip_prefix("Error: No such ")
        .or_else(|| line.strip_prefix("Error response from daemon: No such "))
        .and_then(|text| text.strip_prefix(kind))
        .is_some_and(|text| text.starts_with(": "))
}

fn start_containers(
    config: &Config,
    app: &str,
    targets: impl IntoIterator<Item = Target>,
) -> Result<()> {
    start_containers_mode(config, app, targets, false)
}

fn start_containers_mode(
    config: &Config,
    app: &str,
    targets: impl IntoIterator<Item = Target>,
    fail_on_missing: bool,
) -> Result<()> {
    let mut failed = Vec::new();
    let mut missing_names = Vec::new();
    let mut error = None;
    for target in targets {
        let id = &target.id;
        detail!("starting {}", target.name);
        let vanished = std::cell::Cell::new(false);
        let result = proc::containers(config, ["start", id], |stderr| {
            let summary = format!("Error: failed to start containers: {id}");
            let is_missing = stderr.lines().any(|line| missing(line, "container"))
                && stderr
                    .lines()
                    .all(|line| missing(line, "container") || line == summary);
            if is_missing {
                vanished.set(true);
            }
            is_missing
        });
        if vanished.get() && fail_on_missing {
            warn!(
                "container {} no longer exists and could not be restarted",
                target.name
            );
            missing_names.push(target.name);
        } else if let Err(err) = result {
            warn!("cannot start container {}: {err:#}", target.name);
            failed.push(target);
            error.get_or_insert(err);
        }
    }
    let path = journal(config);
    if let Some(error) = error {
        save(&path, &Journal::new(app, failed), true)?;
        return Err(error).with_context(|| format!(
            "containers could not be started; fix the Docker errors and rerun to recover them from {}",
            path.display()
        ));
    }
    fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
    ensure!(
        missing_names.is_empty(),
        "stopped container(s) vanished before restart: {}",
        missing_names.join(", ")
    );
    Ok(())
}

fn save(path: &Path, journal: &Journal, replace: bool) -> Result<()> {
    let parent = holo_sys::fs::parent_dir(path);
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(toml::to_string(journal)?.as_bytes())?;
    tmp.as_file().sync_all()?;
    let written = if replace {
        tmp.persist(path)
    } else {
        tmp.persist_noclobber(path)
    };
    written.with_context(|| format!("write {}", path.display()))?;
    holo_sys::fs::sync_dir(parent)
}

fn validate_ids(ids: &[String]) -> Result<()> {
    for id in ids {
        ensure!(
            !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid container ID in backup stop plan"
        );
    }
    Ok(())
}

pub(crate) struct Stopped<'a> {
    config: &'a Config,
    journal: Journal,
    attempted: usize,
    active: bool,
}

impl<'a> Stopped<'a> {
    pub(crate) fn stop(
        config: &'a Config,
        app: &str,
        targets: Vec<Target>,
        interrupt: &Interrupt,
    ) -> Result<Self> {
        let mut guard = Self {
            config,
            journal: Journal::new(app, targets),
            attempted: 0,
            active: false,
        };
        validate_ids(&guard.journal.ids)?;
        if !guard.journal.ids.is_empty() {
            save(&journal(config), &guard.journal, false)?;
            guard.active = true;
            for (id, name) in guard.journal.ids.iter().zip(&guard.journal.names).rev() {
                interrupt.check()?;
                guard.attempted += 1;
                detail!("stopping {name}");
                proc::containers(config, ["stop", id], |_| false)
                    .with_context(|| format!("stop container {name}"))?;
            }
        }
        Ok(guard)
    }

    /// Whether this guard stops any container.
    pub(crate) fn any(&self) -> bool {
        !self.journal.ids.is_empty()
    }

    pub(crate) fn start(&mut self) -> Result<()> {
        self.start_with_mode(false)
    }

    /// Restarts stopped containers like [`Self::start`], but fails (after
    /// clearing vanished containers from the journal) if a stopped container
    /// disappeared before it could be restarted.
    pub(crate) fn start_strict(&mut self) -> Result<()> {
        self.start_with_mode(true)
    }

    fn start_with_mode(&mut self, fail_on_missing: bool) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        self.active = false;
        let first = self.journal.ids.len() - self.attempted;
        let stopped = Journal {
            app: String::new(),
            ids: self.journal.ids.drain(first..).collect(),
            names: self.journal.names.drain(first..).collect(),
        };
        start_containers_mode(
            self.config,
            &self.journal.app,
            stopped.into_targets(),
            fail_on_missing,
        )
    }
}

impl Drop for Stopped<'_> {
    fn drop(&mut self) {
        if let Err(err) = self.start() {
            warn!("{err:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn stops_a_writer_with_a_linked_bind_into_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        let app = data.join("db");
        fs::create_dir(&app).unwrap();
        let alias = data.join("alias");
        std::os::unix::fs::symlink("db", &alias).unwrap();
        let writer = Container {
            id: "abc".to_owned(),
            name: "db".to_owned(),
            mounts: vec![Mount {
                kind: "bind".to_owned(),
                source: alias,
                writable: true,
            }],
            network_mode: "bridge".to_owned(),
            backup_stop: None,
            auto_remove: false,
            paused: false,
        };

        let choice = writer
            .applies(&app, &data, false, &[], &mut BTreeSet::new())
            .unwrap();
        assert!(matches!(choice, Choice::Stop));
    }

    #[test]
    fn stops_a_writer_bound_through_a_link_before_a_closed_folder() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap().join("data");
        let app = data.join("db");
        let private = app.join("private");
        fs::create_dir_all(&private).unwrap();
        fs::write(private.join("writer"), "").unwrap();
        std::os::unix::fs::symlink("db", data.join("alias")).unwrap();
        let containers = Containers {
            items: serde_json::from_value(serde_json::json!([[
                "abc",
                "/writer",
                [{"Type": "bind", "Source": data.join("alias/private/writer"), "RW": true}],
                "bridge",
                null,
                false,
                false
            ]]))
            .unwrap(),
            secrets: Vec::new(),
        };
        let mode = fs::metadata(&private).unwrap().permissions();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&private).is_ok() {
            fs::set_permissions(&private, mode).unwrap();
            return;
        }

        let selection = containers.for_backup(&app, &data, &mut BTreeSet::new());
        fs::set_permissions(&private, mode).unwrap();

        let ids: Vec<_> = selection.unwrap().stop.into_iter().map(|t| t.id).collect();
        assert_eq!(ids, ["abc"]);
    }

    #[test]
    fn refuses_an_auto_remove_writer_or_namespace_dependent() {
        refuses_a_flagged_writer_or_dependent(5, "is removed when it stops (--rm)");
    }

    #[test]
    fn refuses_a_paused_writer_or_namespace_dependent() {
        refuses_a_flagged_writer_or_dependent(6, "is paused, and Docker resumes");
    }

    /// Sets field `field` of the writer, then of its namespace dependent,
    /// and expects `select` to refuse that container with `message`.
    fn refuses_a_flagged_writer_or_dependent(field: usize, message: &str) {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        let app = data.join("db");
        fs::create_dir(&app).unwrap();
        for (flagged, name) in [(0, "writer"), (1, "dependent")] {
            let mut rows = serde_json::json!([
                ["aa", "/writer", [{"Type": "bind", "Source": &app, "RW": true}], "bridge", null, false, false],
                ["bb", "/dependent", [], "container:aa", null, false, false]
            ]);
            rows[flagged][field] = true.into();
            let containers = Containers {
                items: serde_json::from_value(rows).unwrap(),
                secrets: Vec::new(),
            };

            let error = containers
                .select(&app, &data, false, &mut BTreeSet::new())
                .err()
                .unwrap();
            assert!(
                error
                    .to_string()
                    .starts_with(&format!("container {name} {message}")),
                "{error}"
            );
        }
    }

    #[test]
    fn a_journal_without_names_shows_short_ids() {
        let id = "0123456789abcdef0123";
        let journal: Journal =
            toml::from_str(&format!("app = \"plex\"\nids = [\"{id}\", \"ab\"]\n")).unwrap();
        let names: Vec<_> = journal.into_targets().into_iter().map(|t| t.name).collect();
        assert_eq!(names, ["0123456789ab", "ab"]);
    }

    #[test]
    fn a_journal_keeps_names_beside_ids() {
        let journal = Journal::new(
            "plex",
            vec![Target {
                id: "abc".to_owned(),
                name: "plex".to_owned(),
            }],
        );
        let text = toml::to_string(&journal).unwrap();
        let read: Journal = toml::from_str(&text).unwrap();
        let targets = read.into_targets();
        assert_eq!(
            (targets[0].id.as_str(), targets[0].name.as_str()),
            ("abc", "plex")
        );
    }

    #[test]
    fn resolves_exact_container_name_and_id_before_unique_hex_prefix() {
        let containers = Containers {
            items: serde_json::from_value(serde_json::json!([
                ["db9911223344", "/other", [], "bridge", null, false, false],
                ["112233445566", "/db", [], "bridge", null, false, false],
                ["ab1100000000", "/one", [], "bridge", null, false, false],
                ["ab2200000000", "/two", [], "bridge", null, false, false],
                [
                    "999999999999",
                    "/dep",
                    [],
                    "container:db",
                    null,
                    false,
                    false
                ]
            ]))
            .unwrap(),
            secrets: Vec::new(),
        };
        // Exact name `db` wins over hex ID prefix `db9911223344`.
        assert_eq!(containers.providers().get(&4), Some(&1));
        assert_eq!(containers.resolve_provider("db9911223344"), Some(0));
        assert_eq!(containers.resolve_provider("db99"), Some(0));
        // Ambiguous hex prefix `ab` does not pick arbitrarily.
        assert_eq!(containers.resolve_provider("ab"), None);
        assert_eq!(containers.resolve_provider("ab22"), Some(3));
    }

    #[test]
    fn for_nocow_matches_ancestor_descendant_and_readonly_ignoring_stop_label() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        let target = data.join("plex/config/Library/Databases");
        fs::create_dir_all(target.join("wal")).unwrap();
        let containers = Containers {
            items: serde_json::from_value(serde_json::json!([
                ["aa", "/plex", [{"Type": "bind", "Source": data.join("plex/config"), "RW": true}], "bridge", "false", false, false],
                ["bb", "/reader", [{"Type": "bind", "Source": target.join("wal"), "RW": false}], "bridge", "false", false, false],
                ["cc", "/dep", [], "container:aa", null, false, false],
                ["dd", "/other", [{"Type": "bind", "Source": data.join("sonarr"), "RW": true}], "bridge", null, false, false],
                ["ee", "/ro-all", [{"Type": "bind", "Source": &data, "RW": false}], "bridge", null, false, false]
            ]))
            .unwrap(),
            secrets: Vec::new(),
        };
        let names: Vec<_> = containers
            .for_nocow(&[target], &data)
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(names, ["plex", "reader", "dep"]);
    }

    #[test]
    fn for_nocow_refuses_writable_broad_bind_rm_and_paused() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        let target = data.join("plex/config/Databases");
        fs::create_dir_all(&target).unwrap();

        let broad = Containers {
            items: serde_json::from_value(serde_json::json!([[
                "aa", "/broad", [{"Type": "bind", "Source": &data, "RW": true}], "bridge", null, false, false
            ]]))
            .unwrap(),
            secrets: Vec::new(),
        };
        let err = broad
            .for_nocow(std::slice::from_ref(&target), &data)
            .err()
            .unwrap()
            .to_string();
        assert!(
            err.contains("broad") && err.contains("writable bind"),
            "{err}"
        );

        let rm = Containers {
            items: serde_json::from_value(serde_json::json!([[
                "bb", "/temp", [{"Type": "bind", "Source": data.join("plex/config"), "RW": true}], "bridge", null, true, false
            ]]))
            .unwrap(),
            secrets: Vec::new(),
        };
        assert!(
            rm.for_nocow(std::slice::from_ref(&target), &data)
                .err()
                .unwrap()
                .to_string()
                .contains("--rm")
        );

        let paused = Containers {
            items: serde_json::from_value(serde_json::json!([[
                "cc", "/hold", [{"Type": "bind", "Source": data.join("plex/config"), "RW": true}], "bridge", null, false, true
            ]]))
            .unwrap(),
            secrets: Vec::new(),
        };
        assert!(
            paused
                .for_nocow(&[target], &data)
                .err()
                .unwrap()
                .to_string()
                .contains("paused")
        );
    }

    proptest::proptest! {
        #[test]
        fn proptest_restore_starts_the_entire_network_chain_in_provider_order(
            count in 2usize..16,
            offset in 0usize..16,
            by_name in proptest::bool::ANY,
        ) {
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path().canonicalize().unwrap();
            let app = data.join("db");
            fs::create_dir(&app).unwrap();
            let bind = serde_json::json!({"Type": "bind", "Source": app, "RW": true});
            let mut rows = vec![
                serde_json::json!(["id0", "/svc0", [bind], "bridge", null, false, false]),
                serde_json::json!(["other", "/unrelated", [], "bridge", null, false, false]),
            ];
            let prefix = if by_name { "svc" } else { "id" };
            for i in 1..count {
                let network = format!("container:{prefix}{}", i - 1);
                rows.push(serde_json::json!([
                    format!("id{i}"), format!("/svc{i}"), [], network, null, false, false
                ]));
            }
            rows.reverse();
            rows.rotate_left(offset % count);
            let containers = Containers {
                items: serde_json::from_value(serde_json::Value::Array(rows)).unwrap(),
                secrets: vec![],
            };
            let targets = containers.for_restore(&app, &data).unwrap();
            let names: Vec<_> = targets.into_iter().map(|t| t.name).collect();
            let expected: Vec<_> = (0..count).map(|i| format!("svc{i}")).collect();
            assert_eq!(names, expected);
        }
    }

    #[test]
    fn multi_hop_dependents_restore_mode_and_broad_binds_work() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        let app = data.join("db");
        fs::create_dir(&app).unwrap();

        let containers = Containers {
            items: serde_json::from_value(serde_json::json!([
                ["cc", "/c", [], "container:bb", null, false, false],
                ["bb", "/b", [], "container:aa", null, false, false],
                ["aa", "/a", [{"Type": "bind", "Source": &app, "RW": false}], "bridge", null, false, false],
                ["dd", "/broad", [{"Type": "bind", "Source": &data, "RW": true}], "bridge", null, false, false]
            ]))
            .unwrap(),
            secrets: vec!["s3cr3t".to_owned()],
        };
        let mut warned = BTreeSet::new();
        let bak = containers.for_backup(&app, &data, &mut warned).unwrap();
        assert!(bak.stop.is_empty() && warned.contains("dd"));

        let restore_names: Vec<_> = containers
            .for_restore(&app, &data)
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(restore_names, ["a", "b", "c"]);

        let both = Containers {
            items: serde_json::from_value(serde_json::json!([
                [
                    "ee",
                    "/both-s3cr3t",
                    [
                        {"Type": "bind", "Source": &app, "RW": true},
                        {"Type": "bind", "Source": &data, "RW": false}
                    ],
                    "bridge",
                    null,
                    false,
                    false
                ],
                [
                    "ff",
                    "/dep-ro-broad",
                    [{"Type": "bind", "Source": &data, "RW": false}],
                    "container:ee",
                    null,
                    false,
                    false
                ],
                [
                    "gg",
                    "/indep-ro-broad",
                    [{"Type": "bind", "Source": &data, "RW": false}],
                    "bridge",
                    null,
                    false,
                    false
                ]
            ]))
            .unwrap(),
            secrets: vec!["s3cr3t".to_owned()],
        };
        let (nocow_targets, nocow_logs) =
            crate::test_support::capture_logs(|| both.for_nocow(&[app], &data).unwrap());
        let nocow_names: Vec<&str> = nocow_targets.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(nocow_names, ["both-s3cr3t", "dep-ro-broad"]);
        assert!(
            nocow_logs.contains("container indep-ro-broad binds all of data_dir")
                && !nocow_logs.contains("container dep-ro-broad binds all of data_dir"),
            "{nocow_logs}"
        );
    }

    #[test]
    fn secret_masking_missing_and_validate_ids_helpers_work() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("env.toml"), "TOK = \"env-tok\"\n").unwrap();
        let cfg = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let secrets = collect_mask_secrets(&cfg);
        assert!(secrets.contains(&"env-tok".to_owned()) && !secrets.contains(&String::new()));
        assert_eq!(mask_secrets(&secrets, "hit env-tok"), "hit ********");

        assert!(missing("Error: No such container: abc", "container"));
        assert!(missing(
            "Error response from daemon: No such object: abc",
            "object"
        ));
        assert!(!missing("Error: permission denied", "container"));
        validate_ids(&["0123abcdef".to_owned()]).unwrap();
        assert!(validate_ids(&[String::new()]).is_err());
        assert!(validate_ids(&["not-hex".to_owned()]).is_err());
    }

    #[test]
    fn stopped_guard_recover_and_read_containers_work_with_fake_docker() {
        const PROBE_ENV: &str = "HOLO_TEST_STOPS_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let tmp = crate::test_support::clean_tempdir();
            run_stops_probe(&tmp.path().canonicalize().unwrap());
            return;
        }

        let exe = std::env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        let fake_docker = bin_root.join("docker");
        crate::test_support::write_exec_script(
            &fake_docker,
            r#"#!/bin/sh
cmd="$1"
shift
case "$cmd" in
  ps)
    if [ "$1" = "-q" ]; then printf 'aa11\n'; else printf 'aa11\n'; fi
    exit 0
    ;;
  inspect)
    printf '"aa11" "/app1" [] "bridge" null false false\n'
    exit 0
    ;;
  stop)
    printf 'stop:%s\n' "$1" >> "$HOLO_BACKUP_DIR/ops.log"
    if [ "$1" = "dead02" ]; then printf 'stop failed\n' >&2; exit 1; fi
    exit 0
    ;;
  start)
    printf 'start:%s\n' "$1" >> "$HOLO_BACKUP_DIR/ops.log"
    if [ "$1" = "de0003" ]; then
      printf 'Error response from daemon: No such container: de0003\nError: failed to start containers: de0003\n' >&2
      exit 1
    fi
    if [ "$1" = "fa0004" ]; then
      printf 'Error response from daemon: No such container: fa0004\nError: daemon refused start\n' >&2
      exit 1
    fi
    exit 0
    ;;
esac
exit 1
"#,
        );

        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "stops::tests::stopped_guard_recover_and_read_containers_work_with_fake_docker",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", &bin_root)
            .env("RESTIC_PASSWORD", "stops-pw")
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

    fn target(id: &str, name: &str) -> Target {
        Target {
            id: id.to_owned(),
            name: name.to_owned(),
        }
    }

    fn run_stops_probe(root: &Path) {
        let cfg = Config::load_from(root.join("config.toml"), |name| {
            (name == "HOLO_BACKUP_DIR").then(|| root.display().to_string())
        })
        .unwrap();
        let secrets = collect_mask_secrets(&cfg);
        let interrupt = Interrupt::new(&cfg).unwrap();
        assert_eq!(
            (
                secrets.contains(&"stops-pw".to_owned()),
                Containers::read(&cfg).unwrap().items.len(),
                Containers::read_cancellable(&cfg, &interrupt, Duration::from_secs(5))
                    .unwrap()
                    .items
                    .len(),
                pending(&cfg),
            ),
            (true, 1, 1, false)
        );
        recover(&cfg).unwrap();

        let mut empty = Stopped::stop(&cfg, "plex", Vec::new(), &interrupt).unwrap();
        assert!(!empty.any());
        empty.start().unwrap();

        let mut guard = Stopped::stop(
            &cfg,
            "plex",
            vec![target("aa11", "a"), target("bb22", "b")],
            &interrupt,
        )
        .unwrap();
        assert!(guard.any() && pending(&cfg));
        guard.start().unwrap();
        assert!(!pending(&cfg));

        {
            let _drop_guard =
                Stopped::stop(&cfg, "plex", vec![target("aa11", "a")], &interrupt).unwrap();
            assert!(pending(&cfg));
        }
        assert!(!pending(&cfg));
        verify_stops_error_and_recovery_paths(root, &cfg, &interrupt);
    }

    fn verify_stops_error_and_recovery_paths(root: &Path, cfg: &Config, interrupt: &Interrupt) {
        let mut vanish_ok =
            Stopped::stop(cfg, "plex", vec![target("de0003", "gone")], interrupt).unwrap();
        vanish_ok.start().unwrap();

        let mut present_strict =
            Stopped::stop(cfg, "plex", vec![target("aa11", "a")], interrupt).unwrap();
        present_strict.start_strict().unwrap();

        let mut vanish_strict =
            Stopped::stop(cfg, "plex", vec![target("de0003", "gone")], interrupt).unwrap();
        assert!(vanish_strict.start_strict().is_err());
        assert!(!pending(cfg));

        // Non-NotFound read error (directory at journal path) must fail recover instead of Ok(()).
        fs::create_dir(journal(cfg)).unwrap();
        assert!(recover(cfg).is_err());
        fs::remove_dir(journal(cfg)).unwrap();

        let mut failing =
            Stopped::stop(cfg, "plex", vec![target("fa0004", "bad")], interrupt).unwrap();
        assert!(failing.start().is_err());
        assert!(pending(cfg));
        fs::remove_file(journal(cfg)).unwrap();

        save(
            &journal(cfg),
            &Journal::new(
                "plex",
                vec![target("aa11", "present"), target("ff99", "missing")],
            ),
            false,
        )
        .unwrap();
        recover(cfg).unwrap();
        assert!(!pending(cfg));
        let log = fs::read_to_string(root.join("ops.log")).unwrap();
        assert!(
            log.contains("stop:bb22\nstop:aa11\nstart:aa11\nstart:bb22"),
            "{log}"
        );
    }
}

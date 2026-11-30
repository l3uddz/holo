use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use holo_config::Config;
use holo_log::{detail, note};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::manifest::existing_prefix;
use crate::proc;

const INSPECT: &str = "{{json .Id}} {{json .Name}} {{json .Mounts}} {{json .HostConfig.NetworkMode}} {{json (index .Config.Labels \"holo.backup.stop\")}}";

pub(crate) struct Containers(Vec<Container>);

#[derive(Deserialize)]
struct Container(String, String, Vec<Mount>, String, Option<String>);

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
        let list = proc::docker_output(config, ["ps", "-q"])?;
        let mut containers = Vec::new();
        for ids in list.split_whitespace().collect::<Vec<_>>().chunks(128) {
            let output = proc::docker_output(
                config,
                ["inspect", "--format", INSPECT]
                    .into_iter()
                    .chain(ids.iter().copied()),
            )?;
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
        Ok(Self(containers))
    }

    /// IDs in start order, providers before dependents.
    pub(crate) fn for_app(&self, app: &Path, data: &Path, restore: bool) -> Result<Vec<String>> {
        let mut chosen = BTreeSet::new();
        for (i, container) in self.0.iter().enumerate() {
            if container.applies(app, data, restore)? {
                chosen.insert(i);
            }
        }
        let providers = self.providers();
        add_dependents(&providers, &mut chosen);
        ordered(&self.0, &providers, &chosen)
    }

    fn providers(&self) -> BTreeMap<usize, usize> {
        self.0
            .iter()
            .enumerate()
            .filter_map(|(i, container)| {
                let target = container.3.strip_prefix("container:")?;
                let provider = self
                    .0
                    .iter()
                    .position(|container| container.matches(target))?;
                Some((i, provider))
            })
            .collect()
    }
}

impl Container {
    fn matches(&self, id: &str) -> bool {
        !id.is_empty() && (self.0.starts_with(id) || self.1.trim_start_matches('/') == id)
    }

    fn applies(&self, app: &Path, data: &Path, restore: bool) -> Result<bool> {
        let mut affected = false;
        for mount in self.2.iter().filter(|mount| mount.kind == "bind") {
            let source = existing_prefix(&mount.source)?;
            if !restore && data.starts_with(&source) {
                warn!(
                    "container {} binds all of data_dir through {}; it will keep running",
                    self.1,
                    source.display()
                );
                return Ok(false);
            }
            affected |= source.starts_with(app) && (restore || mount.writable);
        }
        Ok(affected && (restore || self.4.as_deref() != Some("false")))
    }
}

fn add_dependents(providers: &BTreeMap<usize, usize>, chosen: &mut BTreeSet<usize>) {
    loop {
        let before = chosen.len();
        for (&dependent, provider) in providers {
            if chosen.contains(provider) {
                chosen.insert(dependent);
            }
        }
        if chosen.len() == before {
            return;
        }
    }
}

fn ordered(
    containers: &[Container],
    providers: &BTreeMap<usize, usize>,
    chosen: &BTreeSet<usize>,
) -> Result<Vec<String>> {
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
            result.push(containers[i].0.clone());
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
}

fn journal(config: &Config) -> PathBuf {
    config.path().with_file_name("backup-stopped")
}

pub(crate) fn recover(config: &Config) -> Result<()> {
    let path = journal(config);
    let input = match fs::read_to_string(&path) {
        Ok(input) => input,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err).context("read backup-stopped"),
    };
    let saved: Journal =
        toml::from_str(&input).map_err(|_| anyhow::anyhow!("invalid backup-stopped journal"))?;
    validate_ids(&saved.ids)?;
    note!(
        "recovering containers for {} from an interrupted backup or restore",
        saved.app
    );
    let present = proc::docker_output(config, ["ps", "-aq", "--no-trunc"])?;
    let present: BTreeSet<_> = present.lines().collect();
    for id in &saved.ids {
        if !present.contains(id.as_str()) {
            note!("container {id} no longer exists");
            continue;
        }
        proc::docker_output(config, ["start", id])?;
    }
    fs::remove_file(&path).context("remove backup-stopped")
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
    active: bool,
}

impl<'a> Stopped<'a> {
    pub(crate) fn stop(config: &'a Config, app: &str, ids: Vec<String>) -> Result<Self> {
        validate_ids(&ids)?;
        let mut guard = Self {
            config,
            journal: Journal {
                app: app.to_owned(),
                ids,
            },
            active: false,
        };
        if !guard.journal.ids.is_empty() {
            guard.save()?;
            guard.active = true;
            for id in guard.journal.ids.iter().rev() {
                detail!("stopping {id}");
                proc::docker_output(config, ["stop", id])?;
            }
        }
        Ok(guard)
    }

    fn save(&self) -> Result<()> {
        let path = journal(self.config);
        let parent = path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        tmp.write_all(toml::to_string(&self.journal)?.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(&path)
            .context("write backup-stopped")?;
        File::open(parent)?.sync_all()?;
        Ok(())
    }

    pub(crate) fn start(&mut self) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        let mut error = None;
        for id in &self.journal.ids {
            detail!("starting {id}");
            if let Err(err) = proc::docker_output(self.config, ["start", id]) {
                warn!("cannot start container {id}: {err:#}");
                error.get_or_insert(err);
            }
        }
        self.active = false;
        if let Some(error) = error {
            return Err(error)
                .context("some containers could not be started; backup-stopped is retained");
        }
        fs::remove_file(journal(self.config)).context("remove backup-stopped")
    }
}

impl Drop for Stopped<'_> {
    fn drop(&mut self) {
        if let Err(err) = self.start() {
            warn!("{err:#}");
        }
    }
}
